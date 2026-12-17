//! port-of: main/services/bot-runtime/bot-delete.test.ts

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_bot_runtime::bot_session_service::{
    BotDeleteEffect, BotReplyOutcome, BotSendInput, BotSessionService, BotSessionServiceOptions,
    create_bot_session_service,
};
use aiden_bot_runtime::durable_harness::{DurableModelProvider, DurableModelRef, DurableModelRequest};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::bot_directory_name;
use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageLedgerOptions, FileBotMessageLedger,
};
use aiden_bots::rules::store::{BotRuleStore, BotRuleStoreOptions};
use aiden_bots::rules::types::{BotRuleBehavior, BotRuleChange};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, Usage};
use tokio::sync::Notify;

struct FauxModels {
    responses: Mutex<VecDeque<AssistantMessage>>,
    calls: AtomicUsize,
    gate: Option<Arc<Notify>>,
    entered: Arc<AtomicBool>,
}

impl FauxModels {
    fn new(responses: Vec<AssistantMessage>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: AtomicUsize::new(0),
            gate: None,
            entered: Arc::new(AtomicBool::new(false)),
        })
    }

    fn slow(responses: Vec<AssistantMessage>, gate: Arc<Notify>) -> Arc<Self> {
        Arc::new(Self {
            responses: Mutex::new(VecDeque::from(responses)),
            calls: AtomicUsize::new(0),
            gate: Some(gate),
            entered: Arc::new(AtomicBool::new(false)),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.entered.store(true, Ordering::SeqCst);
        let msg = self.responses.lock().unwrap().pop_front().unwrap_or_else(|| faux_text(""));
        let gate = self.gate.clone();
        Box::pin(async move {
            if let Some(g) = gate {
                tokio::select! {
                    _ = g.notified() => {}
                    _ = async {
                        while !signal.aborted() {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    } => {
                        return Err("aborted".to_owned());
                    }
                }
            }
            Ok(msg)
        })
    }
}

fn faux_text(text: &str) -> AssistantMessage {
    AssistantMessage {
        content: vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })],
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn browser_partition(profile: &Path, bot_id: &str) -> std::path::PathBuf {
    profile.join("Partitions").join(format!("aiden-bot-{}", bot_directory_name(bot_id).unwrap()))
}

fn session_with_effects(
    profile: &Path,
    models: Arc<dyn DurableModelProvider>,
    delete_effects: Vec<BotDeleteEffect>,
) -> BotSessionService {
    create_bot_session_service(BotSessionServiceOptions {
        profile_dir: profile.to_path_buf(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(move |_| Arc::clone(&models)),
        build_registry: None,
        resolve_model: Arc::new(|_| {
            Box::pin(async { Ok(Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux".to_owned() })) })
        }),
        known_bot_ids: None,
        after_paused: Vec::new(),
        delete_effects,
        on_pause_error: None,
        on_deleted: None,
        now: None,
    })
    .unwrap()
}

/// rust-only: deleting a Bot mid-turn stops the provider, erases its session and runs every delete effect for that Bot only
#[tokio::test]
async fn deleting_a_bot_mid_turn_stops_the_provider_and_erases_its_session_photo_home_access_routines_chats_and_record()
{
    let profile = tempfile::tempdir().unwrap();
    let gate = Arc::new(Notify::new());
    let faux = FauxModels::slow(vec![faux_text("never"), faux_text("never")], Arc::clone(&gate));
    let routines: Arc<Mutex<HashMap<String, Vec<String>>>> = Arc::new(Mutex::new(HashMap::from([
        ("bot:doomed".to_owned(), vec!["routine-1".to_owned()]),
        ("bot:survivor".to_owned(), vec!["routine-2".to_owned()]),
    ])));
    let doomed_part = browser_partition(profile.path(), "bot:doomed");
    let survivor_part = browser_partition(profile.path(), "bot:survivor");
    std::fs::create_dir_all(&doomed_part).unwrap();
    std::fs::create_dir_all(&survivor_part).unwrap();
    std::fs::write(doomed_part.join("Cookies"), "doomed=1").unwrap();
    std::fs::write(survivor_part.join("Cookies"), "survivor=1").unwrap();

    let routines_c = Arc::clone(&routines);
    let profile_path = profile.path().to_path_buf();
    let session = session_with_effects(
        profile.path(),
        faux.clone(),
        vec![
            Arc::new(move |bot_id| {
                let routines_c = Arc::clone(&routines_c);
                Box::pin(async move {
                    routines_c.lock().unwrap().remove(&bot_id);
                    Ok(())
                })
            }),
            Arc::new(move |bot_id| {
                let part = browser_partition(&profile_path, &bot_id);
                Box::pin(async move {
                    let _ = std::fs::remove_dir_all(part);
                    Ok(())
                })
            }),
        ],
    );

    let mut req = BotSendInput::new("write a lot");
    req.request_id = Some("desk-1".to_owned());
    let sent = session.send("bot:doomed", req).await.unwrap();
    for _ in 0..100 {
        if faux.entered.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let session_c = session.clone();
    let sub_id = sent.submission_id.clone();
    let waiting = tokio::spawn(async move { session_c.reply_outcome("bot:doomed", &sub_id, BotSignal::new()).await });

    session.delete_bot("bot:doomed").await.unwrap();
    assert!(matches!(waiting.await.unwrap().unwrap(), BotReplyOutcome::Interrupted { .. }));
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(faux.calls(), 1);
    assert!(!routines.lock().unwrap().contains_key("bot:doomed"));
    assert!(routines.lock().unwrap().contains_key("bot:survivor"));
    assert!(!doomed_part.exists());
    assert!(survivor_part.exists());
    assert!(!profile.path().join("bots").join(bot_directory_name("bot:doomed").unwrap()).exists());
    // Idempotent second delete.
    session.delete_bot("bot:doomed").await.unwrap();
    session.shutdown().await.unwrap();
}

/// rust-only: a delete whose effect fails reports it and finishes on retry
#[tokio::test]
async fn a_delete_interrupted_between_steps_leaves_the_bot_listed_and_finishes_on_retry_or_restart() {
    let profile = tempfile::tempdir().unwrap();
    let listed: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::from(["bot:first".to_owned()])));
    let fail_once = Arc::new(AtomicBool::new(true));
    let fail_c = Arc::clone(&fail_once);
    let listed_c = Arc::clone(&listed);
    let session = session_with_effects(
        profile.path(),
        FauxModels::new(vec![]),
        vec![Arc::new(move |bot_id| {
            let fail_c = Arc::clone(&fail_c);
            let listed_c = Arc::clone(&listed_c);
            Box::pin(async move {
                if fail_c.swap(false, Ordering::SeqCst) {
                    return Err("Aiden quit while erasing the photo.".to_owned());
                }
                listed_c.lock().unwrap().remove(&bot_id);
                Ok(())
            })
        })],
    );
    let err = session.delete_bot("bot:first").await.unwrap_err();
    assert!(err.contains("erasing the photo"));
    assert!(listed.lock().unwrap().contains("bot:first"));
    session.delete_bot("bot:first").await.unwrap();
    assert!(!listed.lock().unwrap().contains("bot:first"));
    session.shutdown().await.unwrap();
}

/// rust-only: a delete that stops while clearing the Bot's browser clears it on retry
#[tokio::test]
async fn a_delete_that_stops_while_clearing_the_bots_browser_keeps_the_bot_listed_and_clears_its_sign_ins_on_retry_or_restart()
 {
    let profile = tempfile::tempdir().unwrap();
    let part = browser_partition(profile.path(), "bot:browser");
    std::fs::create_dir_all(&part).unwrap();
    std::fs::write(part.join("Cookies"), "session=1").unwrap();
    let fail_once = Arc::new(AtomicBool::new(true));
    let fail_c = Arc::clone(&fail_once);
    let part_c = part.clone();
    let session = session_with_effects(
        profile.path(),
        FauxModels::new(vec![]),
        vec![Arc::new(move |_| {
            let fail_c = Arc::clone(&fail_c);
            let part_c = part_c.clone();
            Box::pin(async move {
                if fail_c.swap(false, Ordering::SeqCst) {
                    return Err("Aiden quit while clearing the Bot's browser.".to_owned());
                }
                let _ = std::fs::remove_dir_all(part_c);
                Ok(())
            })
        })],
    );
    assert!(session.delete_bot("bot:browser").await.is_err());
    assert!(part.exists());
    session.delete_bot("bot:browser").await.unwrap();
    assert!(!part.exists());
    session.shutdown().await.unwrap();
}

/// rust-only: a delete cut short right after the session is erased stays refused, finishes at the next start and is not replayed
#[tokio::test]
async fn a_delete_cut_short_right_after_the_session_is_erased_stays_refused_and_finishes_at_the_next_start() {
    let profile = tempfile::tempdir().unwrap();
    let directory = profile.path().join("bots").join(bot_directory_name("bot:cut").unwrap());
    let models = FauxModels::new(vec![faux_text("hi"), faux_text("still here")]);
    let quit: BotDeleteEffect = Arc::new(|_| Box::pin(async { Err("Aiden quit right after erasing it.".to_owned()) }));
    let crashed = session_with_effects(profile.path(), models.clone(), vec![quit]);
    let sent = crashed.send("bot:cut", BotSendInput::new("hi")).await.unwrap();
    crashed.await_reply("bot:cut", &sent.submission_id, BotSignal::new()).await.unwrap();
    assert!(directory.exists());
    assert!(crashed.delete_bot("bot:cut").await.unwrap_err().contains("quit right after erasing"));
    crashed.shutdown().await.unwrap();
    assert!(!directory.exists(), "the session is gone");

    let finished: Arc<Mutex<Vec<String>>> = Arc::default();
    let counted = || -> BotDeleteEffect {
        let finished = Arc::clone(&finished);
        Arc::new(move |bot_id| {
            finished.lock().unwrap().push(bot_id);
            Box::pin(async { Ok(()) })
        })
    };
    let restarted = session_with_effects(profile.path(), models.clone(), vec![counted()]);
    let refused = restarted.conversation("bot:cut").await.err().expect("a pending delete never recreates the session");
    assert!(refused.contains("no longer exists"), "{refused}");
    restarted.initialize().await.unwrap();
    assert_eq!(*finished.lock().unwrap(), ["bot:cut"], "the remaining effects ran");
    assert!(restarted.conversation("bot:cut").await.is_err());
    assert!(!directory.exists());
    restarted.shutdown().await.unwrap();

    let later = session_with_effects(profile.path(), models, vec![counted()]);
    later.initialize().await.unwrap();
    assert_eq!(finished.lock().unwrap().len(), 1, "a finished delete is not replayed");
    assert!(!later.send("bot:kept", BotSendInput::new("still here?")).await.unwrap().deduped);
    later.shutdown().await.unwrap();
}

/// ts: deleting a Bot erases its rules; a later edit is refused and never brings its directory back
#[tokio::test]
async fn deleting_a_bot_erases_its_rules_a_later_edit_is_refused_and_never_brings_its_directory_back() {
    let profile = tempfile::tempdir().unwrap();
    let listed = Arc::new(Mutex::new(HashSet::from(["bot:doomed".to_owned(), "bot:survivor".to_owned()])));
    let store = || {
        let listed = Arc::clone(&listed);
        BotRuleStore::new(BotRuleStoreOptions::new(profile.path().to_path_buf(), move |bot_id| {
            listed.lock().unwrap().contains(bot_id)
        }))
    };
    let custom = |text: &str, behavior| BotRuleChange::AddCustom { text: text.to_owned(), behavior };
    let rules = Arc::new(store());
    assert!(rules.update("bot:doomed", 0, &custom("order food", BotRuleBehavior::HandOff)).unwrap().ok);
    let stricter =
        BotRuleChange::SetBehavior { rule_id: "default.delete".to_owned(), behavior: BotRuleBehavior::HandOff };
    assert!(rules.update("bot:survivor", 0, &stricter).unwrap().ok);
    let directory = profile.path().join("bots").join(bot_directory_name("bot:doomed").unwrap());
    assert!(directory.join("rules.json").exists());
    let (erasing, record) = (Arc::clone(&rules), Arc::clone(&listed));
    let session = session_with_effects(
        profile.path(),
        FauxModels::new(vec![]),
        vec![Arc::new(move |bot_id| {
            let erased = erasing.forget_bot(&bot_id).map(|_| ()).map_err(|error| error.to_string());
            record.lock().unwrap().remove(&bot_id);
            Box::pin(async move { erased })
        })],
    );
    session.delete_bot("bot:doomed").await.unwrap();
    assert!(!directory.exists());
    assert!(rules.update("bot:doomed", 1, &custom("book a flight", BotRuleBehavior::Ask)).is_err());
    // After a restart the Bot store no longer knows it, so a fresh store refuses too.
    let restarted = store();
    assert!(restarted.update("bot:doomed", 0, &custom("book a flight", BotRuleBehavior::Ask)).is_err());
    assert!(!directory.exists(), "no edit brings the deleted Bot's directory back");
    let kept = restarted.rules("bot:survivor").unwrap();
    let delete = kept.iter().find(|rule| rule.id == "default.delete").unwrap();
    assert_eq!(delete.behavior, BotRuleBehavior::HandOff);
    session.shutdown().await.unwrap();
}

/// ts: deleting a Bot forgets its message envelopes on either side
#[tokio::test]
async fn deleting_a_bot_forgets_its_message_envelopes_on_either_side() {
    let profile = tempfile::tempdir().unwrap();
    let book_path = profile.path().join("bots").join("bot-messages.json");
    let ledger = Arc::new(FileBotMessageLedger::new(BotMessageLedgerOptions::new(move || book_path.clone(), || 1_000)));
    for (id, from, to) in [("d1", "bot:a", "bot:b"), ("d2", "bot:b", "bot:a")] {
        ledger
            .reserve(BotMessageDelivery {
                id: id.to_owned(),
                from_bot_id: from.to_owned(),
                to_bot_id: to.to_owned(),
                hop: 1,
                parent_delivery_id: None,
                child_delivery_id: None,
                target_request_id: "req-1".to_owned(),
                submission_id: None,
                created_at: 1_000,
                deadline: 9_999_999,
                settled_at: None,
                status: BotMessageDeliveryStatus::Delivered,
                outcome: None,
                message: "ping".to_owned(),
                from_name: "A".to_owned(),
                to_name: "B".to_owned(),
                initial_answer: None,
                child_outcome: None,
                parent_fallback_outcome: None,
                child_reserved: None,
                replay_target: Some(to.to_owned()),
                task_id: None,
                waiting: Vec::new(),
                effects: vec![BotMessageEffect {
                    id: format!("{id}:target"),
                    kind: BotMessageEffectKind::Target,
                    bot_id: to.to_owned(),
                    request_id: Some("req-1".to_owned()),
                    text: Some("ping".to_owned()),
                    data: None,
                    submission_id: None,
                    acknowledged_at: None,
                }],
            })
            .unwrap();
    }
    let ledger_c = Arc::clone(&ledger);
    let session = session_with_effects(
        profile.path(),
        FauxModels::new(vec![]),
        vec![Arc::new(move |bot_id| {
            let ledger_c = Arc::clone(&ledger_c);
            Box::pin(async move {
                ledger_c.forget_bot(&bot_id).map_err(|e| e.to_string())?;
                Ok(())
            })
        })],
    );
    session.delete_bot("bot:a").await.unwrap();
    assert!(ledger.get("d1").unwrap().is_none());
    assert!(ledger.get("d2").unwrap().is_none());
    session.shutdown().await.unwrap();
}

mod full_delete_cases {
    use super::*;
    use aiden_bot_runtime::bot_app_adapters::{
        BotStoreAdapter, ChatStoreAdapter, FileLegacyTranscriptWipeAdapter, FileMigrationSealAdapter,
        LifecycleJournalAdapter, ManagedWorkspaceAdapter,
    };
    use aiden_bot_runtime::bot_session_service::BotSessionErrorReason;
    use aiden_bots::application_service::{
        AppBotBinding, AppCatalogPort, AppCatalogSnapshot, AppRetainedProvider, BotApplicationDeps,
        BotApplicationError, BotApplicationService, BotCapabilityStoreAppPort, CreateBotApplicationInput,
        CreateBotChatInput,
    };
    use aiden_bots::avatar_store::{
        BotAvatarDimensions, BotAvatarMutationScope, BotAvatarNormalizer, BotAvatarSource, BotAvatarSourceMimeType,
        BotAvatarStore, BotAvatarStoreOptions, FileBotAvatarStorage, FileBotAvatarStorageOptions, PutBotAvatarInput,
    };
    use aiden_bots::bot_store::BotStore;
    use aiden_bots::capability::catalog_core::{ClosureOpaqueIdMint, build_bot_capability_catalog_snapshot_from_value};
    use aiden_bots::capability::shared::{BotCustomSelection, BotNoticeStatus};
    use aiden_bots::capability::store::{BotCapabilityStore, BotCapabilityStoreOptions, StoreCreateChatPolicyInput};
    use aiden_bots::lifecycle_journal::{FileBotLifecycleJournalOptions, create_bot_lifecycle_journal};
    use aiden_bots::managed_workspace::{
        BotManagedWorkspaceCore, FileBotManagedWorkspaceStorageOptions, create_bot_managed_workspace_service,
    };
    use aiden_bots::mutation_gate::BotMutationGate;
    use aiden_bots::types::{BotCreateInput, DEFAULT_BOT_AVATAR};
    use aiden_chats::{AppendMeta, ChatStore, ChatStoreOptions, NewChat};
    use aiden_json::json as ajson;

    struct PassthroughNormalizer;
    impl BotAvatarNormalizer for PassthroughNormalizer {
        fn normalize(
            &self,
            source: &BotAvatarSource,
            _dimensions: BotAvatarDimensions,
        ) -> Result<Vec<u8>, aiden_bots::avatar_store::BotAvatarError> {
            Ok(source.bytes.clone())
        }
    }

    const OWNER: &str = "desktop";
    const AUDIENCE: &str = "desktop";

    fn faux_model() -> DurableModelRef {
        DurableModelRef { provider: "faux".to_owned(), model_id: "faux-1".to_owned() }
    }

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
                    .map_err(|e| BotApplicationError::Other(e.to_string()))?;
            let providers = full_snapshot
                .resources
                .providers
                .iter()
                .map(|p| {
                    (
                        p.option.id.clone(),
                        p.source_id.clone(),
                        p.models
                            .iter()
                            .map(|m| (m.option.id.clone(), m.source_id.clone(), m.option.available))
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

    struct OpenedProfile {
        app: BotApplicationService,
        bot_store: Arc<BotStore>,
        chat_store: Arc<ChatStore>,
        capability_store: Arc<BotCapabilityStore>,
        managed: Arc<BotManagedWorkspaceCore>,
        avatars: Arc<BotAvatarStore>,
        cleared_journals: Arc<Mutex<Vec<String>>>,
        partitions_root: std::path::PathBuf,
    }

    struct ProfileOpts {
        fail_photo_once: bool,
        fail_browser_once: bool,
        wipe: bool,
    }

    impl Default for ProfileOpts {
        fn default() -> Self {
            Self { fail_photo_once: false, fail_browser_once: false, wipe: true }
        }
    }

    fn open_profile(profile: &Path, opts: ProfileOpts) -> OpenedProfile {
        let chats_dir = profile.join("chats");
        let ws_root = profile.join("bot-homes");
        let av_root = profile.join("bot-avatars");
        std::fs::create_dir_all(&chats_dir).unwrap();
        std::fs::create_dir_all(&ws_root).unwrap();
        std::fs::create_dir_all(&av_root).unwrap();
        let bot_store = Arc::new(BotStore::at(profile));
        let chat_store = Arc::new(ChatStore::new(chats_dir, ChatStoreOptions::default()));
        let p = profile.to_path_buf();
        let capability_store = Arc::new(BotCapabilityStore::new(BotCapabilityStoreOptions::new(move || p.clone())));
        let managed = Arc::new(create_bot_managed_workspace_service(
            FileBotManagedWorkspaceStorageOptions { root: Box::new(move || ws_root.clone()), sync_directory: None },
            None,
            None,
        ));
        let j_root = profile.to_path_buf();
        let journal = Arc::new(create_bot_lifecycle_journal(FileBotLifecycleJournalOptions {
            root: Box::new(move || j_root.clone()),
            now: None,
            on_durability_warning: None,
            sync_directory: None,
        }));
        let avatars = Arc::new(BotAvatarStore::new(BotAvatarStoreOptions {
            storage: Box::new(FileBotAvatarStorage::new(FileBotAvatarStorageOptions {
                root: Box::new(move || av_root.clone()),
                before_manifest_publish: None,
            })),
            normalizer: Box::new(PassthroughNormalizer),
            now: None,
            mint_asset_id: None,
            mint_asset_revision: None,
        }));
        let partitions_root = profile.join("bot-browser-partitions");
        let cleared_journals: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let photo_fail = Arc::new(AtomicBool::new(opts.fail_photo_once));
        let avatars_del = Arc::clone(&avatars);
        let delete_bot_photo = Arc::new(move |bot_id: &str| {
            if photo_fail.swap(false, Ordering::SeqCst) {
                return Err(BotApplicationError::Other("quit while erasing the photo".to_owned()));
            }
            avatars_del.delete_bot(bot_id).map_err(|e| BotApplicationError::Other(e.to_string()))
        });

        let browser_fail = Arc::new(AtomicBool::new(opts.fail_browser_once));
        let part_root_del = partitions_root.clone();
        let delete_bot_browser_profile = Arc::new(move |bot_id: &str| {
            if browser_fail.swap(false, Ordering::SeqCst) {
                return Err(BotApplicationError::Other("error while clearing the Bot's browser".to_owned()));
            }
            let dir = part_root_del.join(bot_id);
            if dir.exists() {
                std::fs::remove_dir_all(&dir).map_err(|e| BotApplicationError::Other(e.to_string()))?;
            }
            Ok(())
        });

        let cleared_c = Arc::clone(&cleared_journals);
        let legacy_transcript_wipe: Option<Arc<dyn aiden_bots::application_service::AppLegacyTranscriptWipePort>> =
            opts.wipe.then(|| {
                Arc::new(FileLegacyTranscriptWipeAdapter::new(
                    profile,
                    Arc::new(move |chat_id: &str| {
                        cleared_c.lock().unwrap().push(chat_id.to_owned());
                        Ok(())
                    }),
                )) as Arc<dyn aiden_bots::application_service::AppLegacyTranscriptWipePort>
            });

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
            delete_chat_with_effects: None,
            delete_bot_photo: Some(delete_bot_photo),
            forget_bot_approval_rules: None,
            delete_bot_browser_profile: Some(delete_bot_browser_profile),
            legacy_transcript_wipe,
            assert_chat_deletion_allowed: None,
            known_preset_ids: HashSet::new(),
            capture_analytics_reporter: None,
            mint_bot_id: None,
            mint_chat_id: None,
            mint_operation_id: None,
        });

        OpenedProfile {
            app,
            bot_store,
            chat_store,
            capability_store,
            managed,
            avatars,
            cleared_journals,
            partitions_root,
        }
    }

    struct CreatedBot {
        bot_id: String,
        chat_id: String,
        home_path: std::path::PathBuf,
        partition: std::path::PathBuf,
    }

    fn create_bot_with_data(opened: &OpenedProfile, name: &str) -> CreatedBot {
        let bot = opened
            .app
            .create_bot(CreateBotApplicationInput {
                audience_id: AUDIENCE.to_owned(),
                bot_id: None,
                bot: BotCreateInput {
                    name: name.to_owned(),
                    description: None,
                    instructions: format!("{name} instructions"),
                    avatar: DEFAULT_BOT_AVATAR,
                },
                preset_id: None,
                source: None,
                access: None,
                grant_full_web_search: false,
            })
            .unwrap();
        let workspace = opened.managed.resolve(&bot.id).unwrap();
        let chat = opened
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
        let home_path = std::path::PathBuf::from(&workspace.home_path);
        std::fs::write(home_path.join("memory.md"), format!("{name} remembers.")).unwrap();
        let partition = opened.partitions_root.join(&bot.id);
        std::fs::create_dir_all(&partition).unwrap();
        std::fs::write(partition.join("Cookies"), format!("{name}-session=1")).unwrap();
        // Valid 256x256 PNG header for BotAvatarStore::put.
        let edge = aiden_bots::avatar_store::BOT_AVATAR_CANONICAL_EDGE.to_be_bytes();
        let mut png_canonical: Vec<u8> =
            vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52];
        png_canonical.extend_from_slice(&edge);
        png_canonical.extend_from_slice(&edge);
        png_canonical.extend_from_slice(&[
            0x08, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
            0x42, 0x60, 0x82,
        ]);
        opened
            .avatars
            .put(PutBotAvatarInput {
                scope: BotAvatarMutationScope {
                    owner_id: OWNER.to_owned(),
                    bot_id: bot.id.clone(),
                    expected_asset_revision: None,
                    operation_id: uuid::Uuid::new_v4().to_string(),
                },
                source: BotAvatarSource { bytes: png_canonical, mime_type: BotAvatarSourceMimeType::ImagePng },
            })
            .unwrap();
        CreatedBot { bot_id: bot.id, chat_id: chat.id, home_path, partition }
    }

    fn session_for(
        profile: &Path,
        opened: &OpenedProfile,
        models: Arc<FauxModels>,
        routines: Arc<Mutex<HashMap<String, Vec<String>>>>,
        quit_after_session_destroyed: bool,
    ) -> BotSessionService {
        let app_c = opened.app.clone();
        let routines_c = Arc::clone(&routines);
        let quit_once = Arc::new(AtomicBool::new(quit_after_session_destroyed));
        let mut effects: Vec<BotDeleteEffect> = Vec::new();
        effects.push(Arc::new(move |_bot_id| {
            let quit = Arc::clone(&quit_once);
            Box::pin(async move {
                if quit.swap(false, Ordering::SeqCst) {
                    return Err("quit right after erasing the session".to_owned());
                }
                Ok(())
            })
        }));
        effects.push(Arc::new(move |bot_id| {
            let routines_c = Arc::clone(&routines_c);
            Box::pin(async move {
                routines_c.lock().unwrap().remove(&bot_id);
                Ok(())
            })
        }));
        effects.push(Arc::new(move |bot_id| {
            let app_c = app_c.clone();
            Box::pin(async move { app_c.delete_bot(&bot_id).map_err(|e| e.to_string()) })
        }));
        let bots_store = Arc::clone(&opened.bot_store);
        create_bot_session_service(BotSessionServiceOptions {
            profile_dir: profile.to_path_buf(),
            config_dir: None,
            service_dir: None,
            models: Arc::new(move |_| Arc::clone(&models) as Arc<dyn DurableModelProvider>),
            build_registry: None,
            resolve_model: Arc::new(|_| Box::pin(async { Ok(Some(faux_model())) })),
            known_bot_ids: Some(Arc::new(move || {
                let store = Arc::clone(&bots_store);
                Box::pin(async move {
                    let ids = store.list().map_err(|e| e.to_string())?.into_iter().map(|b| b.id).collect();
                    Ok(ids)
                })
            })),
            after_paused: Vec::new(),
            delete_effects: effects,
            on_pause_error: None,
            on_deleted: None,
            now: None,
        })
        .unwrap()
    }

    fn assert_erased(profile: &Path, opened: &OpenedProfile, bot_id: &str, home_path: &Path, chat_id: &str) {
        assert!(!opened.partitions_root.join(bot_id).exists(), "browser sign-ins");
        // Read back from disk, as a later start would.
        let fresh = open_profile(profile, ProfileOpts { wipe: false, ..Default::default() });
        fresh.app.initialize().unwrap();
        assert!(fresh.bot_store.get(bot_id).unwrap().is_none(), "record");
        assert!(!fresh.bot_store.stored_ids().unwrap().iter().any(|id| id == bot_id), "record on disk");
        assert!(!home_path.exists(), "managed home directory");
        assert!(!fresh.managed.list_bindings().unwrap().iter().any(|home| home.bot_id == bot_id), "home binding");
        assert!(fresh.capability_store.get_bot_policy(bot_id).is_err(), "access policy");
        assert!(fresh.capability_store.get_chat_policy(chat_id).is_err(), "chat access policy");
        assert!(fresh.chat_store.get(chat_id).unwrap().is_none(), "chat row");
        assert!(fresh.avatars.metadata(OWNER, bot_id).unwrap().is_none(), "photo");
        assert!(!profile.join("bots").join(bot_directory_name(bot_id).unwrap()).exists(), "session directory");
    }

    /// ts: deleting a Bot mid-turn stops the provider and erases its session, photo, home, access, routines, chats and record
    #[tokio::test]
    async fn deleting_a_bot_mid_turn_stops_the_provider_and_erases_all_stores() {
        let profile = tempfile::tempdir().unwrap();
        let opened = open_profile(profile.path(), ProfileOpts::default());
        opened.app.initialize().unwrap();
        let doomed = create_bot_with_data(&opened, "Doomed");
        let survivor = create_bot_with_data(&opened, "Survivor");
        let routines = Arc::new(Mutex::new(HashMap::from([
            (doomed.bot_id.clone(), vec!["routine-1".to_owned()]),
            (survivor.bot_id.clone(), vec!["routine-2".to_owned()]),
        ])));
        let gate = Arc::new(Notify::new());
        let models = FauxModels::slow(vec![faux_text("slow"), faux_text("never")], Arc::clone(&gate));
        let session = session_for(profile.path(), &opened, Arc::clone(&models), Arc::clone(&routines), false);

        let sent = session
            .send(
                &doomed.bot_id,
                BotSendInput { request_id: Some("desk-1".to_owned()), ..BotSendInput::new("write a lot") },
            )
            .await
            .unwrap();
        for _ in 0..100 {
            if models.calls() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let session_w = session.clone();
        let doomed_id = doomed.bot_id.clone();
        let sub_id = sent.submission_id.clone();
        let waiting =
            tokio::spawn(async move { session_w.reply_outcome(&doomed_id, &sub_id, BotSignal::new()).await.unwrap() });

        session.delete_bot(&doomed.bot_id).await.unwrap();
        assert!(matches!(waiting.await.unwrap(), BotReplyOutcome::Interrupted { .. }));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(models.calls(), 1, "the provider stops receiving requests");
        assert!(!routines.lock().unwrap().contains_key(&doomed.bot_id));
        let listed: Vec<String> = opened.app.list().unwrap().into_iter().map(|b| b.id).collect();
        assert_eq!(listed, vec![survivor.bot_id.clone()]);
        assert_erased(profile.path(), &opened, &doomed.bot_id, &doomed.home_path, &doomed.chat_id);

        // Idempotent across both layers.
        session.delete_bot(&doomed.bot_id).await.unwrap();
        opened.app.delete_bot(&doomed.bot_id).unwrap();

        // Survivor keeps everything.
        assert!(routines.lock().unwrap().contains_key(&survivor.bot_id));
        assert_eq!(std::fs::read_to_string(survivor.home_path.join("memory.md")).unwrap(), "Survivor remembers.");
        assert_eq!(std::fs::read_to_string(survivor.partition.join("Cookies")).unwrap(), "Survivor-session=1");
        assert!(opened.avatars.metadata(OWNER, &survivor.bot_id).unwrap().is_some());
        assert_eq!(opened.app.get_canonical_chat(&survivor.bot_id).unwrap().unwrap().id, survivor.chat_id);
        session.shutdown().await.unwrap();
    }

    /// ts: a delete interrupted between steps leaves the Bot listed and finishes on retry or restart
    #[tokio::test]
    async fn a_delete_interrupted_between_steps_leaves_the_bot_listed_and_finishes_on_retry_or_restart() {
        let profile = tempfile::tempdir().unwrap();
        let opened = open_profile(profile.path(), ProfileOpts { fail_photo_once: true, ..Default::default() });
        opened.app.initialize().unwrap();
        let first = create_bot_with_data(&opened, "First");
        let second = create_bot_with_data(&opened, "Second");
        let routines = Arc::new(Mutex::new(HashMap::new()));
        let session = session_for(profile.path(), &opened, FauxModels::new(vec![]), Arc::clone(&routines), false);

        let err = session.delete_bot(&first.bot_id).await.unwrap_err();
        assert!(err.contains("quit while erasing the photo"));
        let mut listed: Vec<String> = opened.app.list().unwrap().into_iter().map(|b| b.id).collect();
        listed.sort();
        let mut expected = vec![first.bot_id.clone(), second.bot_id.clone()];
        expected.sort();
        assert_eq!(listed, expected, "the Bot stays listed so the person can delete it again");

        // Retry in same process.
        session.delete_bot(&first.bot_id).await.unwrap();
        assert_eq!(
            opened.app.list().unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>(),
            vec![second.bot_id.clone()]
        );
        assert_erased(profile.path(), &opened, &first.bot_id, &first.home_path, &first.chat_id);
        session.shutdown().await.unwrap();

        // Interrupted again, then restart instead of retrying.
        let crashed = open_profile(profile.path(), ProfileOpts { fail_photo_once: true, ..Default::default() });
        crashed.app.initialize().unwrap();
        assert!(
            crashed.app.delete_bot(&second.bot_id).unwrap_err().to_string().contains("quit while erasing the photo")
        );
        assert_eq!(crashed.app.list().unwrap().len(), 1);

        let restarted = open_profile(profile.path(), ProfileOpts::default());
        restarted.app.initialize().unwrap();
        assert!(restarted.app.list().unwrap().is_empty());
        assert_erased(profile.path(), &restarted, &second.bot_id, &second.home_path, &second.chat_id);
    }

    /// ts: a delete that stops while clearing the Bot's browser keeps the Bot listed and clears its sign-ins on retry or restart
    #[tokio::test]
    async fn a_delete_that_stops_while_clearing_the_bots_browser_keeps_the_bot_listed() {
        let profile = tempfile::tempdir().unwrap();
        let opened = open_profile(profile.path(), ProfileOpts { fail_browser_once: true, ..Default::default() });
        opened.app.initialize().unwrap();
        let first = create_bot_with_data(&opened, "First");
        let second = create_bot_with_data(&opened, "Second");

        assert!(opened.app.delete_bot(&first.bot_id).unwrap_err().to_string().contains("clearing the Bot's browser"));
        assert!(opened.app.list().unwrap().iter().any(|b| b.id == first.bot_id));
        assert!(first.partition.exists());

        opened.app.delete_bot(&first.bot_id).unwrap();
        assert_erased(profile.path(), &opened, &first.bot_id, &first.home_path, &first.chat_id);
        assert!(second.partition.exists());

        let crashed = open_profile(profile.path(), ProfileOpts { fail_browser_once: true, ..Default::default() });
        crashed.app.initialize().unwrap();
        assert!(crashed.app.delete_bot(&second.bot_id).unwrap_err().to_string().contains("clearing the Bot's browser"));
        let restarted = open_profile(profile.path(), ProfileOpts::default());
        restarted.app.initialize().unwrap();
        assert!(restarted.app.list().unwrap().is_empty());
        assert_erased(profile.path(), &restarted, &second.bot_id, &second.home_path, &second.chat_id);
    }

    /// ts: a delete cut short right after the session is erased finishes at the next start, and the session never comes back
    #[tokio::test]
    async fn a_delete_cut_short_right_after_the_session_is_erased_finishes_at_the_next_start() {
        let profile = tempfile::tempdir().unwrap();
        let opened = open_profile(profile.path(), ProfileOpts::default());
        opened.app.initialize().unwrap();
        let doomed = create_bot_with_data(&opened, "Doomed");
        let survivor = create_bot_with_data(&opened, "Survivor");
        let routines = Arc::new(Mutex::new(HashMap::from([
            (doomed.bot_id.clone(), vec!["routine-1".to_owned()]),
            (survivor.bot_id.clone(), vec!["routine-2".to_owned()]),
        ])));
        let crashed =
            session_for(profile.path(), &opened, FauxModels::new(vec![faux_text("hi")]), Arc::clone(&routines), true);
        crashed.conversation(&doomed.bot_id).await.unwrap();
        assert!(crashed.delete_bot(&doomed.bot_id).await.unwrap_err().contains("quit right after erasing the session"));
        crashed.shutdown().await.unwrap();
        assert!(!profile.path().join("bots").join(bot_directory_name(&doomed.bot_id).unwrap()).exists());

        let restarted = open_profile(profile.path(), ProfileOpts::default());
        restarted.app.initialize().unwrap();
        assert!(restarted.app.list().unwrap().iter().any(|b| b.id == doomed.bot_id));
        let session = session_for(
            profile.path(),
            &restarted,
            FauxModels::new(vec![faux_text("hi")]),
            Arc::clone(&routines),
            false,
        );
        let refused = session.try_send(&doomed.bot_id, BotSendInput::new("hi")).await.unwrap_err();
        assert_eq!(refused.reason, Some(BotSessionErrorReason::BotDeleted));
        session.initialize().await.unwrap();
        assert_eq!(
            restarted.app.list().unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>(),
            vec![survivor.bot_id.clone()]
        );
        assert!(!routines.lock().unwrap().contains_key(&doomed.bot_id));
        assert!(routines.lock().unwrap().contains_key(&survivor.bot_id));
        assert_erased(profile.path(), &restarted, &doomed.bot_id, &doomed.home_path, &doomed.chat_id);
        session.shutdown().await.unwrap();
    }

    /// ts: Bots archived by an older release are erased at startup with all their data
    #[tokio::test]
    async fn bots_archived_by_an_older_release_are_erased_at_startup_with_all_their_data() {
        let profile = tempfile::tempdir().unwrap();
        let before = open_profile(profile.path(), ProfileOpts::default());
        before.app.initialize().unwrap();
        let archived = create_bot_with_data(&before, "Archived");
        let live = create_bot_with_data(&before, "Live");
        let old_session = session_for(
            profile.path(),
            &before,
            FauxModels::new(vec![faux_text("hi")]),
            Arc::new(Mutex::new(HashMap::new())),
            false,
        );
        old_session.conversation(&archived.bot_id).await.unwrap();
        old_session.shutdown().await.unwrap();

        let bots_file = profile.path().join("bots.json");
        let mut disk: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&bots_file).unwrap()).unwrap();
        for entry in disk["bots"].as_array_mut().unwrap() {
            if entry["id"].as_str() == Some(&archived.bot_id) {
                entry["archivedAt"] = serde_json::json!(1_700_000_000_000i64);
            }
        }
        std::fs::write(&bots_file, serde_json::to_string(&disk).unwrap()).unwrap();

        let after = open_profile(profile.path(), ProfileOpts::default());
        after.app.initialize().unwrap();
        assert_eq!(after.app.list().unwrap().into_iter().map(|b| b.id).collect::<Vec<_>>(), vec![live.bot_id.clone()]);
        let session = session_for(
            profile.path(),
            &after,
            FauxModels::new(vec![faux_text("hi")]),
            Arc::new(Mutex::new(HashMap::new())),
            false,
        );
        session.initialize().await.unwrap();
        assert_erased(profile.path(), &after, &archived.bot_id, &archived.home_path, &archived.chat_id);
        assert_eq!(std::fs::read_to_string(live.home_path.join("memory.md")).unwrap(), "Live remembers.");
        session.shutdown().await.unwrap();
    }

    /// ts: legacy Bot transcripts are wiped once, and the Bot keeps working afterwards
    #[tokio::test]
    async fn legacy_bot_transcripts_are_wiped_once_and_the_bot_keeps_working_afterwards() {
        let profile = tempfile::tempdir().unwrap();
        let legacy = open_profile(profile.path(), ProfileOpts { wipe: false, ..Default::default() });
        legacy.app.initialize().unwrap();
        let acknowledgement = serde_json::json!({
            "version": aiden_bots::capability::shared::BOT_FULL_ACCESS_NOTICE_VERSION,
            "decision": "continue_full",
            "confirmedForeground": true,
        });
        legacy.capability_store.acknowledge_notice(AUDIENCE, &acknowledgement, None, false).unwrap();
        let created = create_bot_with_data(&legacy, "Chatty");
        let snap = StaticCatalog.snapshot(AUDIENCE, Some(&created.bot_id), &[], &[]).unwrap();
        let bot_policy = legacy.capability_store.get_bot_policy(&created.bot_id).unwrap();
        legacy
            .capability_store
            .create_chat_policy(&StoreCreateChatPolicyInput {
                chat_id: "historical-chat",
                bot_id: &created.bot_id,
                expected_bot_policy_revision: &bot_policy.revision,
                catalog: &snap.catalog,
                custom: None,
                assert_current: None,
            })
            .unwrap();
        let hist_in = NewChat {
            id: Some("historical-chat".to_owned()),
            title: Some("Old".to_owned()),
            bot_id: Some(created.bot_id.clone()),
            ..Default::default()
        };
        legacy.chat_store.create(hist_in).unwrap();
        legacy
            .chat_store
            .append_message(
                "historical-chat",
                &ajson!({"role": "user", "content": "older secret"}),
                AppendMeta::default(),
            )
            .unwrap();
        legacy
            .chat_store
            .append_message(
                &created.chat_id,
                &ajson!({"role": "user", "content": "remember my secret"}),
                AppendMeta::default(),
            )
            .unwrap();
        legacy
            .chat_store
            .append_message(
                &created.chat_id,
                &ajson!({"role": "assistant", "content": "I will."}),
                AppendMeta::default(),
            )
            .unwrap();

        let upgraded = open_profile(profile.path(), ProfileOpts::default());
        upgraded.app.initialize().unwrap();
        let canonical = upgraded.chat_store.get(&created.chat_id).unwrap().unwrap();
        assert!(canonical.get("messages").and_then(|v| v.as_array()).is_some_and(|a| a.is_empty()));
        assert!(upgraded.chat_store.get("historical-chat").unwrap().is_none());
        assert!(upgraded.capability_store.get_chat_policy("historical-chat").is_err());
        // The Bot still works: its authority admits against the same chat, and a turn runs.
        assert_eq!(upgraded.app.get_canonical_chat(&created.bot_id).unwrap().unwrap().id, created.chat_id);
        assert!(upgraded.app.authorize_retained_chat(AUDIENCE, &created.bot_id, &created.chat_id, "write"));
        assert_eq!(*upgraded.cleared_journals.lock().unwrap(), vec![created.chat_id.clone()]);

        let session = session_for(
            profile.path(),
            &upgraded,
            FauxModels::new(vec![faux_text("fresh start")]),
            Arc::new(Mutex::new(HashMap::new())),
            false,
        );
        let sent = session
            .send(
                &created.bot_id,
                BotSendInput { request_id: Some("after-wipe".to_owned()), ..BotSendInput::new("hello again") },
            )
            .await
            .unwrap();
        let outcome = session.reply_outcome(&created.bot_id, &sent.submission_id, BotSignal::new()).await.unwrap();
        assert_eq!(outcome, BotReplyOutcome::Completed { text: "fresh start".to_owned() });
        session.shutdown().await.unwrap();

        // Wipe never repeats.
        upgraded
            .chat_store
            .append_message(
                &created.chat_id,
                &ajson!({"role": "user", "content": "new message"}),
                AppendMeta::default(),
            )
            .unwrap();
        let again = open_profile(profile.path(), ProfileOpts::default());
        again.app.initialize().unwrap();
        let after_msgs = again.chat_store.get(&created.chat_id).unwrap().unwrap();
        assert_eq!(after_msgs.get("messages").and_then(|v| v.as_array()).map(|a| a.len()), Some(1));
        assert!(again.cleared_journals.lock().unwrap().is_empty());
    }
}
