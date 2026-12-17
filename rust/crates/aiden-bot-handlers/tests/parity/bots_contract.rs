//! port-of: main/handlers/bots.contract.test.ts
//!
//! Behavioral ports of the production-wiring guards: each case drives the real module that owns
//! the invariant (`aiden-bot-handlers`, `aiden-bots`, `aiden-bot-runtime`, `aiden-telegram`,
//! `aiden-chats`) rather than re-declaring the expected values.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_lazy_groups::{
    BotPlatformCapabilities, BotStartupOutcome, start_bot_application_then_reconcile,
};
use aiden_bot_handlers::bot_photo::{BotPhotoBotLookup, BotPhotoHandlerDeps};
use aiden_bot_handlers::ipc::{IpcResult, RendererDocumentOwner};
use aiden_bot_handlers::mount::BotHandlers;
use aiden_bot_runtime::bot_app_adapters::{
    BotStoreAdapter, ChatStoreAdapter, FileMigrationSealAdapter, LifecycleJournalAdapter, ManagedWorkspaceAdapter,
};
use aiden_bots::application_service::{
    AppBotBinding, AppCatalogPort, AppCatalogSnapshot, AppRetainedProvider, BotApplicationDeps, BotApplicationError,
    BotApplicationService, BotCapabilityStoreAppPort, CreateBotApplicationInput, CreateBotChatInput,
};
use aiden_bots::avatar_store::{
    BOT_AVATAR_CANONICAL_EDGE, BotAvatarApplicationAdapter, BotAvatarApplicationMutation, BotAvatarDimensions,
    BotAvatarError, BotAvatarNormalizer, BotAvatarSource, BotAvatarSourceMimeType, BotAvatarUploadRequest,
    FileBotAvatarStorageOptions, create_file_bot_avatar_store,
};
use aiden_bots::bot_store::BotStore;
use aiden_bots::capability::catalog_core::{ClosureOpaqueIdMint, build_bot_capability_catalog_snapshot_from_value};
use aiden_bots::capability::shared::{BOT_FULL_ACCESS_NOTICE_VERSION, BotCustomSelection, BotNoticeStatus};
use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateChatPolicyInput};
use aiden_bots::generation_preparation::{
    BotGenerationChat, ExactBotRuntimeIdentity, RequestedBotGenerationTarget, assert_exact_bot_provider_dispatch,
    prepare_bot_generation,
};
use aiden_bots::inbox_projection::select_canonical_bot_chat as select_canonical_candidate;
use aiden_bots::lifecycle_journal::FileBotLifecycleJournalOptions;
use aiden_bots::managed_workspace::{
    BotManagedWorkspaceIncarnation, BotManagedWorkspaceResolution, FileBotManagedWorkspaceStorageOptions,
    create_bot_managed_workspace_service,
};
use aiden_bots::mutation_gate::BotMutationGate;
use aiden_bots::system_prompt::resolve_bot_for_generation;
use aiden_bots::types::{BotCreateInput, BotDefinition, DEFAULT_BOT_AVATAR};
use aiden_chats::startup::{ChatScopedStore, reconcile_chat_scoped_stores};
use aiden_chats::{ChatStore, ChatStoreOptions, NewChat};
use aiden_json::{Value, json};
use aiden_telegram::binding_authority::TelegramBotBindingAuthorityNarrower;
use aiden_telegram::binding_reconciliation::{
    ReconciledBackingChat, TelegramBotBindingReconciliationDeps, TelegramBotMutationOps,
    reconcile_telegram_bot_bindings,
};
use aiden_telegram::binding_store::{
    TelegramBotBindingInput, TelegramBotBindingStore, TelegramBotBindingStoreOptions, TelegramBotBindingStorePort,
};
use aiden_telegram::binding_validation::{ValidatedChatAccess, ValidatedManagedWorkspace};
use aiden_telegram::bot_reply_outbox::{
    BotReplyOutcome, BotSessionPort, BotSessionSendError, BotSessionSendInput, BotSessionSendResult,
    BotSessionStateKind,
};
use aiden_telegram::profile_mutation_fence::TELEGRAM_PROFILE_CHANGED_MESSAGE;
use aiden_telegram::service_core::{DurableBotSessionState, TelegramRunInputRequest, TelegramRunInputResult};
use aiden_telegram::session::{CompactChatResult, ContextLifecyclePort};
use aiden_telegram::telegram_service::{
    TelegramBotInfo, TelegramConfigStorePatch, TelegramService, TelegramServiceBotDeps, TelegramServiceRuntimeDeps,
    TelegramServiceSettings,
};
use aiden_telegram::telegram_turn::{
    BotTurnAuthorityPreflightInput, ChatTurnLease, CreateTelegramChatInput, TelegramBackgroundOwner,
    TelegramChatRecord, TelegramChatStore, TelegramLlmClient, TelegramLlmStartOptions, TelegramLlmStartParams,
};
use aiden_telegram::types::{PatchField, TelegramSettingsPatch, TelegramWorkspaceRef};
use async_trait::async_trait;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

const AUDIENCE: &str = "desktop:local";
const REVISION: &str = "avatar_revision_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const OWNER: &str = "desktop:photo-owner";

fn canonical_png() -> Vec<u8> {
    let edge = BOT_AVATAR_CANONICAL_EDGE.to_be_bytes();
    let mut png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52];
    png.extend_from_slice(&edge);
    png.extend_from_slice(&edge);
    png.extend_from_slice(&[
        0x08, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
        0x42, 0x60, 0x82,
    ]);
    png
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 0x03) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[(((b[1] & 0x0f) << 2) | (b[2] >> 6)) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(b[2] & 0x3f) as usize] as char } else { '=' });
    }
    out
}

struct CanonicalPngNormalizer;
impl BotAvatarNormalizer for CanonicalPngNormalizer {
    fn normalize(
        &self,
        _source: &BotAvatarSource,
        _dimensions: BotAvatarDimensions,
    ) -> Result<Vec<u8>, BotAvatarError> {
        Ok(canonical_png())
    }
}

struct StoreLookup(Arc<BotStore>);
impl BotPhotoBotLookup for StoreLookup {
    fn get(&self, bot_id: &str) -> IpcResult<Option<BotDefinition>> {
        self.0.get(bot_id).map_err(|error| error.to_string())
    }
}

/// ts: desktop canonical Bot photos cross IPC only through the renderer projection
#[tokio::test]
async fn desktop_canonical_bot_photos_cross_ipc_only_through_the_renderer_projection() {
    let dir = TempDir::new().unwrap();
    let bot_store = Arc::new(BotStore::at(dir.path().join("bots")));
    bot_store
        .create_with_id(
            "bot-photo",
            &BotCreateInput {
                name: "Lookout".to_owned(),
                description: None,
                instructions: "Keep watch.".to_owned(),
                avatar: DEFAULT_BOT_AVATAR,
            },
        )
        .unwrap();
    let root = dir.path().join("private-bot-avatars");
    let root_for_store = root.clone();
    let store = Arc::new(create_file_bot_avatar_store(
        FileBotAvatarStorageOptions { root: Box::new(move || root_for_store.clone()), before_manifest_publish: None },
        Box::new(CanonicalPngNormalizer),
        None,
        Some(Box::new(|| "10000000-0000-4000-8000-000000000001".to_owned())),
        Some(Box::new(|| REVISION.to_owned())),
    ));
    let adapter = Arc::new(BotAvatarApplicationAdapter::new(store, OWNER));
    adapter
        .put(
            BotAvatarApplicationMutation {
                bot_id: "bot-photo".to_owned(),
                expected_asset_revision: None,
                operation_id: "desktop-photo-1".to_owned(),
            },
            BotAvatarUploadRequest {
                mime_type: BotAvatarSourceMimeType::ImagePng,
                data: base64_encode(&canonical_png()),
            },
        )
        .unwrap();
    let handlers = BotHandlers::builder(BotPlatformCapabilities::for_host("darwin", "arm64"))
        .with_photos(BotPhotoHandlerDeps { bots: Arc::new(StoreLookup(Arc::clone(&bot_store))), avatar: adapter })
        .build();
    let live = RendererDocumentOwner::always_live();
    let photo = handlers.invoke("bots:getCanonicalPhoto", live.clone(), json!("bot-photo")).await.unwrap();
    let object = photo.as_object().expect("the canonical photo object");
    assert_eq!(object.len(), 2, "{photo:?}");
    assert_eq!(object.get("assetRevision"), Some(&Value::from(REVISION)));
    let data_url = format!("data:image/png;base64,{}", base64_encode(&canonical_png()));
    assert_eq!(object.get("dataUrl"), Some(&Value::from(data_url.as_str())));
    let wire = aiden_json::to_string(&photo);
    assert!(!wire.contains(&dir.path().to_string_lossy().to_string()), "{wire}");
    assert!(!wire.contains("manifest.json"), "{wire}");
    assert!(!wire.contains(OWNER), "{wire}");

    // A Bot with no photo keeps its semantic face; an unknown or invalid id never leaks a path.
    bot_store
        .create_with_id(
            "bot-plain",
            &BotCreateInput {
                name: "Plain".to_owned(),
                description: None,
                instructions: "Be plain.".to_owned(),
                avatar: DEFAULT_BOT_AVATAR,
            },
        )
        .unwrap();
    assert_eq!(handlers.invoke("bots:getCanonicalPhoto", live.clone(), json!("bot-plain")).await.unwrap(), Value::Null);
    assert_eq!(
        handlers.invoke("bots:getCanonicalPhoto", live.clone(), json!("bot-missing")).await.unwrap(),
        Value::Null
    );
    assert!(handlers.invoke("bots:getCanonicalPhoto", live, json!("../escape")).await.is_err());
}

fn workspace_resolution(bot_id: &str) -> BotManagedWorkspaceResolution {
    BotManagedWorkspaceResolution {
        bot_id: bot_id.to_owned(),
        workspace_id: "8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        home_path: "/private/aiden/bots/home-8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned(),
        created_at: 3,
        incarnation: BotManagedWorkspaceIncarnation { device: "4".to_owned(), inode: "5".to_owned() },
    }
}

/// ts: generation resolves persisted bot identity
#[test]
fn generation_resolves_persisted_bot_identity() {
    let dir = TempDir::new().unwrap();
    let created = {
        let store = BotStore::at(dir.path().join("profile"));
        store
            .create_with_id(
                "bot-gen",
                &BotCreateInput {
                    name: "Researcher".to_owned(),
                    description: Some("Reads sources".to_owned()),
                    instructions: "Cite evidence.".to_owned(),
                    avatar: DEFAULT_BOT_AVATAR,
                },
            )
            .unwrap()
    };
    // Reopen as a later launch does: the identity must come from the persisted store.
    let reopened = BotStore::at(dir.path().join("profile"));
    let resolved =
        resolve_bot_for_generation(Some("bot-gen"), None, |id| reopened.get(id).map_err(|error| error.to_string()))
            .unwrap()
            .expect("persisted Bot");
    assert_eq!(resolved.id, created.id);
    assert_eq!(resolved.revision, created.revision);
    assert_eq!(resolved.name, "Researcher");
    assert!(
        resolve_bot_for_generation(Some("bot-gen"), Some("assistant"), |_| {
            reopened.get("bot-gen").map_err(|error| error.to_string())
        })
        .unwrap_err()
        .contains("Assistant generation mode")
    );
    assert!(
        resolve_bot_for_generation(Some("bot-gen"), None, |_| Ok(None)).unwrap_err().contains("no longer available")
    );

    let chat = BotGenerationChat {
        id: "chat-gen".to_owned(),
        bot_id: Some("bot-gen".to_owned()),
        workspace_id: Some("8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned()),
        provider_id: Some("provider-1".to_owned()),
        model: Some("model-1".to_owned()),
    };
    let requested = RequestedBotGenerationTarget {
        workspace_id: Some("8604cafe-0648-4b86-bdaa-fc6f27cc4781".to_owned()),
        provider_id: "provider-1".to_owned(),
        model: "model-1".to_owned(),
    };
    let prepared = prepare_bot_generation(
        &chat,
        &resolved,
        &requested,
        None,
        |bot_id| {
            assert_eq!(bot_id, "bot-gen");
            Ok(workspace_resolution(bot_id))
        },
        |provider, model, _, _conversation| {
            Ok(ExactBotRuntimeIdentity { provider_id: provider.to_owned(), model_id: model.to_owned() })
        },
    )
    .unwrap();
    assert_eq!(prepared.bot.id, created.id);
    assert_eq!((prepared.provider_id.as_str(), prepared.model.as_str()), ("provider-1", "model-1"));
    assert!(assert_exact_bot_provider_dispatch("provider-1", "model-1", "provider-2", "model-1").is_err());

    struct Candidate {
        id: &'static str,
        created: i64,
        updated: i64,
    }
    impl aiden_bots::inbox_projection::CanonicalBotChatCandidate for Candidate {
        fn chat_id(&self) -> &str {
            self.id
        }
        fn created_at(&self) -> i64 {
            self.created
        }
        fn updated_at(&self) -> i64 {
            self.updated
        }
    }
    let canonical = select_canonical_candidate(&[
        Candidate { id: "chat-old", created: 1, updated: 10 },
        Candidate { id: "chat-new", created: 2, updated: 20 },
    ])
    .unwrap();
    assert_eq!(canonical.id, "chat-new");
}

// ---------------------------------------------------------------------------
// Real Bot application fixture for copy/delete, retained chat, delete cleanup and startup.
// ---------------------------------------------------------------------------

struct StaticCatalog;
impl AppCatalogPort for StaticCatalog {
    fn snapshot(
        &self,
        _audience_id: &str,
        _bot_id: Option<&str>,
        _retained_bindings: &[AppBotBinding],
        _retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        let inventory = serde_json::json!({
            "providers": [{
                "sourceId": "faux",
                "label": "Faux",
                "available": true,
                "connectionFingerprint": "1".repeat(64),
                "models": [{
                    "sourceId": "faux-1",
                    "label": "Faux 1",
                    "available": true,
                    "modelFingerprint": "3".repeat(64),
                }],
            }],
            "fileScopes": [
                {
                    "sourceId": "full_mac",
                    "label": "Full Mac",
                    "kind": "full_mac",
                    "available": true,
                    "scopeFingerprint": "7".repeat(64),
                },
                {
                    "sourceId": "bot_home",
                    "label": "Bot folder",
                    "kind": "bot_home",
                    "available": true,
                    "scopeFingerprint": "8".repeat(64),
                },
            ],
            "shell": { "available": true, "shellFingerprint": "5".repeat(64) },
            "connections": [],
            "skills": [],
            "otherCapabilities": [],
        });
        let mint = ClosureOpaqueIdMint(|ns, _src, exact| {
            format!("{}-{}", format!("{ns:?}").to_ascii_lowercase(), &exact[..16])
        });
        let full_snapshot =
            build_bot_capability_catalog_snapshot_from_value(&inventory, BotNoticeStatus::Pending, &mint)
                .map_err(|error| BotApplicationError::Other(error.to_string()))?;
        let providers = full_snapshot
            .resources
            .providers
            .iter()
            .map(|provider| {
                (
                    provider.option.id.clone(),
                    provider.source_id.clone(),
                    provider
                        .models
                        .iter()
                        .map(|model| (model.option.id.clone(), model.source_id.clone(), model.option.available))
                        .collect(),
                )
            })
            .collect();
        Ok(AppCatalogSnapshot {
            catalog: full_snapshot.catalog.clone(),
            providers,
            file_scopes: Vec::new(),
            connections: Vec::new(),
            other_capabilities: Vec::new(),
            full_snapshot: Some(full_snapshot),
        })
    }

    fn snapshot_for_runtime(
        &self,
        _bot_id: Option<&str>,
        _retained_bindings: &[AppBotBinding],
        _retained_providers: &[AppRetainedProvider],
    ) -> Result<AppCatalogSnapshot, BotApplicationError> {
        self.snapshot(AUDIENCE, None, &[], &[])
    }

    fn bind_custom(
        &self,
        _audience_id: &str,
        _bot_id: Option<&str>,
        _selection: &BotCustomSelection,
        _catalog_revision: &str,
        _snapshot: &AppCatalogSnapshot,
    ) -> Result<AppBotBinding, BotApplicationError> {
        Ok(AppBotBinding {
            version: 1,
            source_provider_id: "faux".to_owned(),
            source_model_id: "faux-1".to_owned(),
            file_scopes: Vec::new(),
            connections: Vec::new(),
            extra: None,
        })
    }

    fn reconcile(
        &self,
        _binding: &AppBotBinding,
        _audience_id: &str,
        _bot_id: &str,
        _snapshot: &AppCatalogSnapshot,
    ) -> Result<String, BotApplicationError> {
        Ok("ready".to_owned())
    }
}

type DeleteChatEffects = Arc<
    dyn Fn(
            &str,
            &dyn Fn(Option<&aiden_bots::application_service::AppChat>) -> Result<(), BotApplicationError>,
        ) -> Result<(), BotApplicationError>
        + Send
        + Sync,
>;

struct OpenedProfile {
    app: BotApplicationService,
    _bot_store: Arc<BotStore>,
    chat_store: Arc<ChatStore>,
    capability_store: Arc<BotCapabilityStore>,
    managed: Arc<BotManagedWorkspaceCoreAlias>,
}

type BotManagedWorkspaceCoreAlias = aiden_bots::managed_workspace::BotManagedWorkspaceCore;

fn open_profile(profile: &Path, delete_chat_with_effects: Option<DeleteChatEffects>) -> OpenedProfile {
    let chats_dir = profile.join("chats");
    let ws_root = profile.join("bot-homes");
    std::fs::create_dir_all(&chats_dir).unwrap();
    std::fs::create_dir_all(&ws_root).unwrap();
    let bot_store = Arc::new(BotStore::at(profile));
    let chat_store = Arc::new(ChatStore::new(chats_dir, ChatStoreOptions::default()));
    let p = profile.to_path_buf();
    let capability_store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || p.clone())));
    let ws_root_for_service = ws_root.clone();
    let managed = Arc::new(create_bot_managed_workspace_service(
        FileBotManagedWorkspaceStorageOptions {
            root: Box::new(move || ws_root_for_service.clone()),
            sync_directory: None,
        },
        None,
        None,
    ));
    let journal_root = profile.to_path_buf();
    let journal =
        Arc::new(aiden_bots::lifecycle_journal::create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
            root: Box::new(move || journal_root.clone()),
            now: None,
            on_durability_warning: None,
            sync_directory: None,
        }));
    let app = BotApplicationService::new(BotApplicationDeps {
        bot_store: Arc::new(BotStoreAdapter::new(Arc::clone(&bot_store))),
        chat_store: Arc::new(ChatStoreAdapter::new(Arc::clone(&chat_store))),
        capability_store: Arc::new(BotCapabilityStoreAppPort::new(Arc::clone(&capability_store))),
        catalog: Arc::new(StaticCatalog),
        managed_workspace: Arc::new(ManagedWorkspaceAdapter::new(Arc::clone(&managed))),
        lifecycle_journal: Arc::new(LifecycleJournalAdapter::new(journal)),
        migration_seal: Arc::new(FileMigrationSealAdapter::new(profile)),
        mutation_gate: BotMutationGate::new(),
        inventory_leases: None,
        approved_folders: None,
        model_thinking_levels: None,
        delete_chat_with_effects,
        delete_bot_photo: None,
        forget_bot_approval_rules: None,
        delete_bot_browser_profile: None,
        legacy_transcript_wipe: None,
        assert_chat_deletion_allowed: None,
        known_preset_ids: Default::default(),
        capture_analytics_reporter: None,
        mint_bot_id: None,
        mint_chat_id: None,
        mint_operation_id: None,
    });
    OpenedProfile { app, _bot_store: bot_store, chat_store, capability_store, managed }
}

fn create_bot_and_chat(profile: &OpenedProfile) -> (BotDefinition, aiden_bots::application_service::AppChat) {
    let bot = profile
        .app
        .create_bot(CreateBotApplicationInput {
            audience_id: AUDIENCE.to_owned(),
            bot_id: None,
            bot: BotCreateInput {
                name: "Planner".to_owned(),
                description: None,
                instructions: "Plan.".to_owned(),
                avatar: DEFAULT_BOT_AVATAR,
            },
            preset_id: None,
            source: None,
            access: None,
            grant_full_web_search: false,
        })
        .unwrap();
    let chat = profile
        .app
        .create_chat(&CreateBotChatInput {
            audience_id: AUDIENCE.to_owned(),
            bot_id: bot.id.clone(),
            provider_id: None,
            model: None,
            chat_id: None,
            assert_current: None,
        })
        .unwrap();
    (bot, chat)
}

fn notice_ack() -> serde_json::Value {
    serde_json::json!({
        "version": BOT_FULL_ACCESS_NOTICE_VERSION,
        "decision": "continue_full",
        "confirmedForeground": true,
    })
}

/// ts: copy, fork, and delete route Bot chats through the transaction-owned service
#[test]
fn copy_fork_and_delete_route_bot_chats_through_the_transaction_owned_service() {
    let dir = TempDir::new().unwrap();
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let chat_store_slot: Arc<Mutex<Option<Arc<ChatStore>>>> = Arc::new(Mutex::new(None));
    let effect_events = Arc::clone(&events);
    let slot_for_effects = Arc::clone(&chat_store_slot);
    let delete_effects: DeleteChatEffects = Arc::new(move |chat_id, assert_current| {
        effect_events.lock().unwrap().push(format!("effects:{chat_id}"));
        assert_current(None)?;
        let store = slot_for_effects.lock().unwrap().clone().expect("chat store wired");
        store.remove(chat_id).map_err(|error| BotApplicationError::Other(error.to_string()))
    });
    let profile = open_profile(dir.path(), Some(delete_effects));
    *chat_store_slot.lock().unwrap() = Some(Arc::clone(&profile.chat_store));
    profile.app.initialize().unwrap();
    let (bot, _first_chat) = create_bot_and_chat(&profile);
    let workspace = profile.managed.resolve(&bot.id).unwrap();

    // A second persisted chat for the same Bot is historical once the canonical chat is chosen;
    // copy reopens the canonical chat without duplicating it, and delete refuses both historical
    // and persistent independent deletes through the transaction-owned service.
    profile
        .chat_store
        .create(NewChat {
            id: Some("chat-second".to_owned()),
            title: Some("Second".to_owned()),
            workspace_id: Some(workspace.workspace_id.clone()),
            bot_id: Some(bot.id.clone()),
            ..Default::default()
        })
        .unwrap();
    let catalog = StaticCatalog.snapshot_for_runtime(None, &[], &[]).unwrap();
    let bot_policy = profile.capability_store.get_bot_policy(&bot.id).unwrap();
    profile
        .capability_store
        .create_chat_policy(&StoreCreateChatPolicyInput {
            chat_id: "chat-second",
            bot_id: &bot.id,
            expected_bot_policy_revision: &bot_policy.revision,
            catalog: &catalog.catalog,
            custom: None,
            assert_current: None,
        })
        .unwrap();
    let chats = profile.app.list_chats(&bot.id).unwrap();
    assert_eq!(chats.len(), 2);
    let canonical_id = aiden_bots::application_service::select_canonical_bot_chat(&chats).unwrap().id;
    let historical_id = chats.iter().find(|chat| chat.id != canonical_id).unwrap().id.clone();
    assert_ne!(canonical_id, historical_id);
    let copied = profile.app.copy_chat(&bot.id, &historical_id).unwrap();
    assert_eq!(copied.id, canonical_id);
    assert_eq!(profile.app.list_chats(&bot.id).unwrap().len(), 2);
    assert!(matches!(
        profile.app.delete_chat(&bot.id, &historical_id),
        Err(BotApplicationError::HistoricalChatReadOnly)
    ));
    assert!(matches!(
        profile.app.delete_chat(&bot.id, &canonical_id),
        Err(BotApplicationError::PersistentChatDeletion)
    ));

    // Deleting the Bot routes every chat through the transaction-owned effects hook and removes
    // the chats and identity (runtime cleanup preserved).
    profile.app.delete_bot(&bot.id).unwrap();
    assert!(profile.app.get(&bot.id).unwrap().is_none());
    assert!(profile.chat_store.get(&canonical_id).unwrap().is_none());
    assert!(profile.chat_store.get(&historical_id).unwrap().is_none());
    let mut recorded = events.lock().unwrap().clone();
    recorded.sort();
    let mut expected = vec![format!("effects:{canonical_id}"), format!("effects:{historical_id}")];
    expected.sort();
    assert_eq!(recorded, expected);
}

/// ts: Remote production wires Bot notice and retained-chat policy authority
#[test]
fn remote_production_wires_bot_notice_and_retained_chat_policy_authority() {
    let dir = TempDir::new().unwrap();
    let profile = open_profile(&dir.path().join("profile"), None);
    profile.app.initialize().unwrap();
    let (bot, chat) = create_bot_and_chat(&profile);

    // Without an acknowledged notice, an audience cannot retain active write authority.
    assert!(profile.app.authorize_retained_chat(AUDIENCE, &bot.id, &chat.id, "read"));
    assert!(!profile.app.authorize_retained_chat(AUDIENCE, &bot.id, &chat.id, "write"));
    profile.capability_store.acknowledge_notice(AUDIENCE, &notice_ack(), None, false).unwrap();
    assert!(profile.app.authorize_retained_chat(AUDIENCE, &bot.id, &chat.id, "write"));
    assert!(!profile.app.authorize_retained_chat(AUDIENCE, &bot.id, "chat:missing", "read"));
    assert!(!profile.app.authorize_retained_chat(AUDIENCE, "bot:missing", &chat.id, "read"));

    // Device revocation removes that audience's notice acceptance, keeps the desktop acceptance,
    // and is idempotent on retry (a crash between tombstone and cleanup can repeat it).
    let acknowledgement = notice_ack();
    profile.capability_store.acknowledge_notice("device:phone", &acknowledgement, None, false).unwrap();
    assert!(!profile.capability_store.notice_status("device:phone").unwrap().requires_acknowledgement());
    assert!(profile.capability_store.revoke_notice_audience("device:phone").unwrap());
    assert!(profile.capability_store.notice_status("device:phone").unwrap().requires_acknowledgement());
    assert!(!profile.capability_store.notice_status(AUDIENCE).unwrap().requires_acknowledgement());
    assert!(!profile.capability_store.revoke_notice_audience("device:phone").unwrap());
}

// ---------------------------------------------------------------------------
// Compact real TelegramService fixture (no socket, no real Bot API).
// ---------------------------------------------------------------------------

struct StubLease;
impl ChatTurnLease for StubLease {
    fn release(&self) {}
    fn settle_async_work(&self) {}
}

struct StubLlm;
#[async_trait]
impl TelegramLlmClient for StubLlm {
    fn begin_chat_turn(&self, _: &str, _: &str, _: &str) -> Option<Box<dyn ChatTurnLease>> {
        Some(Box::new(StubLease))
    }
    async fn start(
        &self,
        _: &str,
        _: TelegramLlmStartParams,
        _: TelegramBackgroundOwner,
        _: TelegramLlmStartOptions,
    ) -> Result<bool, String> {
        Ok(false)
    }
    fn is_chat_busy(&self, _: &str) -> bool {
        false
    }
    async fn wait_for_chat_idle(&self, _: &str) -> bool {
        true
    }
}

struct StubChats;
#[async_trait]
impl TelegramChatStore for StubChats {
    async fn create(&self, _: CreateTelegramChatInput) -> Result<TelegramChatRecord, String> {
        Err("no chat store in this fixture".to_owned())
    }
    async fn get(&self, _: &str) -> Result<Option<TelegramChatRecord>, String> {
        Ok(None)
    }
    async fn append_message(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &[aiden_telegram::queue::TelegramAttachment],
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<TelegramChatRecord, String> {
        Err("no chat store in this fixture".to_owned())
    }
}

struct StubLifecycle;
#[async_trait]
impl ContextLifecyclePort for StubLifecycle {
    async fn compact_chat(&self, _: &str, _: &str) -> CompactChatResult {
        CompactChatResult::Compacted { tokens_before: 0, estimated_tokens_after: 0 }
    }
    async fn cancel_chat(&self, _: &str, _: &str) {}
}

struct StubBotSession;
#[async_trait]
impl BotSessionPort for StubBotSession {
    async fn send(&self, _: &str, _: BotSessionSendInput) -> Result<BotSessionSendResult, BotSessionSendError> {
        Err(BotSessionSendError::Other("no Bot session in this fixture".to_owned()))
    }
    async fn await_reply(
        &self,
        _: &str,
        _: &str,
        _: tokio_util::sync::CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        Ok(BotReplyOutcome::Completed { text: String::new() })
    }
}

struct TestBotDeps {
    binding_store: Arc<TelegramBotBindingStore>,
    revoked: Mutex<Vec<String>>,
}

impl TestBotDeps {
    fn new(root: std::path::PathBuf) -> Self {
        Self {
            binding_store: Arc::new(TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(root))),
            revoked: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl TelegramServiceBotDeps for TestBotDeps {
    fn binding_store(&self) -> Arc<dyn TelegramBotBindingStorePort> {
        self.binding_store.clone()
    }
    fn bot_session_port(&self) -> Arc<dyn BotSessionPort> {
        Arc::new(StubBotSession)
    }
    async fn bot_session_state(&self, _: &str) -> Result<DurableBotSessionState, String> {
        Ok(DurableBotSessionState { kind: BotSessionStateKind::Idle, active_submission_id: None })
    }
    async fn bot_session_stop(&self, _: &str, _: Option<&str>) -> Result<DurableBotSessionState, String> {
        Ok(DurableBotSessionState { kind: BotSessionStateKind::Idle, active_submission_id: None })
    }
    async fn get_bot(&self, _: &str) -> Result<Option<TelegramBotInfo>, String> {
        Ok(None)
    }
    async fn is_bot_deletion_pending(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    async fn resolve_managed_workspace(&self, bot_id: &str) -> Result<ValidatedManagedWorkspace, String> {
        Ok(ValidatedManagedWorkspace { bot_id: bot_id.to_owned(), workspace_id: format!("ws-{bot_id}") })
    }
    async fn get_chat_access(&self, chat_id: &str) -> Result<ValidatedChatAccess, String> {
        Ok(ValidatedChatAccess { bot_id: "bot-default".to_owned(), chat_id: chat_id.to_owned() })
    }
    async fn revoke_notice_audience(&self, audience_id: &str) -> Result<(), String> {
        self.revoked.lock().unwrap().push(audience_id.to_owned());
        Ok(())
    }
    async fn preflight_bot_turn_authority(&self, _: BotTurnAuthorityPreflightInput) -> Result<(), String> {
        Ok(())
    }
    async fn write_bot_inbound_attachment(
        &self,
        _: &str,
        _: Option<&str>,
        _: &str,
        _: &str,
        _: &[u8],
    ) -> Result<String, String> {
        Ok(String::new())
    }
}

struct TestRuntimeDeps {
    user_data: std::path::PathBuf,
    settings: Mutex<TelegramServiceSettings>,
    secrets: Mutex<HashMap<String, String>>,
    bot_deps: Arc<TestBotDeps>,
    llm: StubLlm,
    chats: StubChats,
    lifecycle: Arc<StubLifecycle>,
}

impl TestRuntimeDeps {
    fn new(user_data: std::path::PathBuf, bot_deps: Arc<TestBotDeps>) -> Self {
        Self {
            user_data,
            settings: Mutex::new(TelegramServiceSettings::default()),
            secrets: Mutex::new(HashMap::new()),
            bot_deps,
            llm: StubLlm,
            chats: StubChats,
            lifecycle: Arc::new(StubLifecycle),
        }
    }
}

fn apply_patch<T>(target: &mut Option<T>, field: PatchField<T>) {
    if let PatchField::Set(value) = field {
        *target = value;
    }
}

#[async_trait]
impl TelegramServiceRuntimeDeps for TestRuntimeDeps {
    fn user_data_dir(&self) -> std::path::PathBuf {
        self.user_data.clone()
    }
    fn bot_deps(&self) -> Option<Arc<dyn TelegramServiceBotDeps>> {
        Some(self.bot_deps.clone() as Arc<dyn TelegramServiceBotDeps>)
    }
    async fn get_settings(&self) -> Result<TelegramServiceSettings, String> {
        Ok(self.settings.lock().unwrap().clone())
    }
    async fn set_settings(&self, patch: TelegramConfigStorePatch) -> Result<TelegramServiceSettings, String> {
        let mut s = self.settings.lock().unwrap();
        apply_patch(&mut s.telegram.telegram_enabled, patch.telegram_enabled);
        apply_patch(&mut s.telegram.telegram_allowed_user_id, patch.telegram_allowed_user_id);
        apply_patch(&mut s.telegram.telegram_provider_id, patch.telegram_provider_id);
        apply_patch(&mut s.telegram.telegram_model, patch.telegram_model);
        apply_patch(&mut s.telegram.telegram_thinking_level, patch.telegram_thinking_level);
        apply_patch(&mut s.telegram.telegram_draft_previews, patch.telegram_draft_previews);
        apply_patch(&mut s.telegram.telegram_activity, patch.telegram_activity);
        apply_patch(&mut s.telegram.telegram_rendering, patch.telegram_rendering);
        apply_patch(&mut s.telegram.telegram_voice_mode, patch.telegram_voice_mode);
        apply_patch(&mut s.telegram.telegram_workspace_id, patch.telegram_workspace_id);
        apply_patch(&mut s.telegram.telegram_threaded_mode, patch.telegram_threaded_mode);
        apply_patch(&mut s.telegram.telegram_active_profile, patch.telegram_active_profile);
        apply_patch(&mut s.telegram.telegram_profiles, patch.telegram_profiles);
        apply_patch(&mut s.telegram.last_provider_id, patch.last_provider_id);
        apply_patch(&mut s.telegram.last_model, patch.last_model);
        Ok(s.clone())
    }
    async fn list_workspaces(&self) -> Result<Vec<TelegramWorkspaceRef>, String> {
        Ok(Vec::new())
    }
    async fn get_workspace(&self, _: &str) -> Result<Option<TelegramWorkspaceRef>, String> {
        Ok(None)
    }
    async fn get_secret(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }
    async fn has_secret(&self, key: &str) -> Result<bool, String> {
        Ok(self.secrets.lock().unwrap().contains_key(key))
    }
    async fn set_secret(&self, key: &str, value: &str) -> Result<(), String> {
        self.secrets.lock().unwrap().insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    async fn delete_secret(&self, key: &str) -> Result<(), String> {
        self.secrets.lock().unwrap().remove(key);
        Ok(())
    }
    async fn list_providers(&self) -> Result<Vec<aiden_telegram::telegram_service::TelegramServiceProvider>, String> {
        Ok(Vec::new())
    }
    async fn get_provider(
        &self,
        _: &str,
    ) -> Result<Option<aiden_telegram::telegram_service::TelegramServiceProvider>, String> {
        Ok(None)
    }
    fn llm_client(&self) -> &dyn TelegramLlmClient {
        &self.llm
    }
    fn chat_store(&self) -> &dyn TelegramChatStore {
        &self.chats
    }
    fn context_lifecycle(&self) -> Arc<dyn ContextLifecyclePort> {
        self.lifecycle.clone()
    }
    async fn stop_chat_work(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    async fn admit_run_input(&self, _: TelegramRunInputRequest) -> Result<TelegramRunInputResult, String> {
        Ok(TelegramRunInputResult::default())
    }
}

async fn bind_bot(store: &TelegramBotBindingStore, bot_id: &str, profile: &str, chat_id: i64, owner_user_id: i64) {
    let input = TelegramBotBindingInput {
        bot_id: bot_id.to_owned(),
        profile: profile.to_owned(),
        chat_id,
        thread_id: None,
        owner_user_id,
        workspace_id: format!("ws-{bot_id}"),
        backing_workspace_id: format!("ws-{bot_id}"),
    };
    store.bind(input).await.unwrap();
}

/// ts: Telegram profile reset and deletion share the binding incarnation fence
#[tokio::test]
async fn telegram_profile_reset_and_deletion_share_the_binding_incarnation_fence() {
    let dir = TempDir::new().unwrap();
    let bot_deps = Arc::new(TestBotDeps::new(dir.path().join("bindings")));
    let deps = Arc::new(TestRuntimeDeps::new(dir.path().to_path_buf(), Arc::clone(&bot_deps)));
    let service = TelegramService::new(deps);

    // Deletion of a named profile takes the shared profile fence: an in-flight binding on that
    // profile is invalidated and refused, and the binding is disabled before the profile is gone.
    service.create_profile("work").await.unwrap();
    service
        .set_active_settings(TelegramSettingsPatch {
            telegram_allowed_user_id: PatchField::some(77),
            ..Default::default()
        })
        .await
        .unwrap();
    bind_bot(&bot_deps.binding_store, "bot-work", "work", 77, 77).await;

    let fence = service.profile_fence_arc();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let binding_task = tokio::spawn({
        let fence = Arc::clone(&fence);
        let release = Arc::clone(&release);
        async move {
            fence
                .run_binding("work", |admission| async move {
                    let _ = entered_tx.send(());
                    release.notified().await;
                    admission.assert_current()
                })
                .await
        }
    });
    entered_rx.await.unwrap();
    let delete_task = tokio::spawn({
        let service = Arc::clone(&service);
        async move { service.delete_profile("work").await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    assert!(!binding_task.is_finished(), "the lane stays held until the binding settles");
    release.notify_one();
    assert_eq!(binding_task.await.unwrap(), Err(TELEGRAM_PROFILE_CHANGED_MESSAGE.to_owned()));
    assert!(delete_task.await.unwrap().is_ok());
    assert_eq!(service.active_profile(), "default");
    assert!(bot_deps.binding_store.get("bot-work", false).await.unwrap().is_none());
    let disabled = bot_deps.binding_store.get("bot-work", true).await.unwrap().unwrap();
    assert!(!disabled.enabled);
    assert_eq!(bot_deps.revoked.lock().unwrap().as_slice(), &["telegram:work:owner:77".to_owned()]);

    // Resetting the active profile's pairing takes the same fence and authority reduction.
    service
        .set_active_settings(TelegramSettingsPatch {
            telegram_allowed_user_id: PatchField::some(88),
            ..Default::default()
        })
        .await
        .unwrap();
    bind_bot(&bot_deps.binding_store, "bot-default", "default", 88, 88).await;
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let release = Arc::new(tokio::sync::Notify::new());
    let reset_binding_task = tokio::spawn({
        let release = Arc::clone(&release);
        async move {
            fence
                .run_binding("default", |admission| async move {
                    let _ = entered_tx.send(());
                    release.notified().await;
                    admission.assert_current()
                })
                .await
        }
    });
    entered_rx.await.unwrap();
    let reset_task = tokio::spawn({
        let service = Arc::clone(&service);
        async move { service.reset_pairing().await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    assert!(!reset_binding_task.is_finished());
    release.notify_one();
    assert_eq!(reset_binding_task.await.unwrap(), Err(TELEGRAM_PROFILE_CHANGED_MESSAGE.to_owned()));
    assert!(reset_task.await.unwrap().is_ok());
    assert!(bot_deps.binding_store.get("bot-default", false).await.unwrap().is_none());
    let revoked = bot_deps.revoked.lock().unwrap().clone();
    assert_eq!(revoked, vec!["telegram:work:owner:77".to_owned(), "telegram:default:owner:88".to_owned()]);
}

struct ReconcileDeps {
    store: Arc<TelegramBotBindingStore>,
    authority: TelegramBotBindingAuthorityNarrower,
}

#[async_trait]
impl TelegramBotBindingReconciliationDeps for ReconcileDeps {
    async fn list_bindings(&self) -> Result<Vec<aiden_telegram::types::TelegramBotBinding>, String> {
        self.store.list(true).await
    }
    async fn disable_binding(&self, bot_id: &str) -> Result<(), String> {
        self.authority.disable_bot(bot_id).await.map(|_| ())
    }
    async fn with_bot_mutation(&self, _: &str) -> Result<Box<dyn TelegramBotMutationOps>, String> {
        Err("Bot mutation gate unavailable".to_owned())
    }
    async fn get_chat(&self, _: &str) -> Result<Option<ReconciledBackingChat>, String> {
        Ok(None)
    }
    async fn get_chat_access_bot_id(&self, _: &str) -> Result<String, String> {
        Err("Bot mutation health unavailable".to_owned())
    }
}

/// ts: Telegram authority reduction stays independent from Bot mutation health
#[tokio::test]
async fn telegram_authority_reduction_stays_independent_from_bot_mutation_health() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(TelegramBotBindingStore::new(TelegramBotBindingStoreOptions::new(dir.path().to_path_buf())));
    bind_bot(&store, "bot-reconcile", "work", 91, 91).await;
    let authority = TelegramBotBindingAuthorityNarrower::new(store.clone());
    let deps = ReconcileDeps { store: Arc::clone(&store), authority };
    let result = reconcile_telegram_bot_bindings(&deps).await.unwrap();
    assert_eq!(result.inspected, 1);
    assert_eq!(result.disabled, 1);
    assert!(store.get("bot-reconcile", false).await.unwrap().is_none());
    let disabled = store.get("bot-reconcile", true).await.unwrap().unwrap();
    assert!(!disabled.enabled);
}

/// ts: Bot startup migration precedes chat reconciliation projection and deletion preserves runtime cleanup
#[tokio::test]
async fn bot_startup_migration_precedes_chat_reconciliation_projection_and_deletion_preserves_runtime_cleanup() {
    let dir = TempDir::new().unwrap();
    let profile_dir = dir.path().join("profile");
    let profile = open_profile(&profile_dir, None);
    let seal_path = profile_dir.join("bot-service").join("bot-capability-migration-seal.json");
    assert!(!seal_path.exists());
    let chats_dir = dir.path().join("startup-chats");
    std::fs::create_dir_all(&chats_dir).unwrap();
    let chat_store = Arc::new(ChatStore::new(chats_dir, ChatStoreOptions::default()));
    chat_store
        .create(NewChat {
            id: Some("chat-startup".to_owned()),
            title: Some("Startup".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let reconciled_ids: Arc<Mutex<Vec<BTreeSet<String>>>> = Arc::new(Mutex::new(Vec::new()));
    struct RecordingStore(Arc<Mutex<Vec<BTreeSet<String>>>>);
    impl ChatScopedStore for RecordingStore {
        fn reconcile_chats(&self, valid_chat_ids: &BTreeSet<String>) -> Result<(), String> {
            self.0.lock().unwrap().push(valid_chat_ids.clone());
            Ok(())
        }
    }
    let observed_seal = Arc::new(Mutex::new(None));
    let app_for_start = profile.app.clone();
    let reconciled_for_start = Arc::clone(&reconciled_ids);
    let seal_for_start = Arc::clone(&observed_seal);
    let seal_path_for_start = seal_path.clone();
    let chat_store_for_start = Arc::clone(&chat_store);
    let (outcome, reconciled) = start_bot_application_then_reconcile(
        true,
        move || async move { app_for_start.initialize().map_err(|error| error.to_string()) },
        || Ok(()),
        |_, _| {},
        move || async move {
            *seal_for_start.lock().unwrap() = Some(seal_path_for_start.exists());
            let store = RecordingStore(reconciled_for_start);
            reconcile_chat_scoped_stores(&chat_store_for_start, &[&store]).map_err(|error| error.to_string())
        },
    )
    .await;
    assert_eq!(outcome, BotStartupOutcome::Started);
    assert_eq!(*observed_seal.lock().unwrap(), Some(true), "migration seal exists before reconciliation");
    let valid = reconciled.unwrap();
    assert!(valid.contains("chat-startup"));
    assert_eq!(reconciled_ids.lock().unwrap().as_slice(), &[valid]);

    // Deletion removes chats, the managed home and the identity through the service's own order.
    let (bot, chat) = create_bot_and_chat(&profile);
    let home_path = profile.managed.resolve(&bot.id).unwrap().home_path;
    assert!(std::path::Path::new(&home_path).exists());
    profile.app.delete_bot(&bot.id).unwrap();
    assert!(profile.app.get(&bot.id).unwrap().is_none());
    assert!(profile.chat_store.get(&chat.id).unwrap().is_none());
    assert!(!std::path::Path::new(&home_path).exists());
    assert!(profile.managed.resolve(&bot.id).is_err());
}
