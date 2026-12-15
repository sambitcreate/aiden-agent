//! port-of: main/services/aiden-remote-bots.test.ts
//!
//! The TS `fixture()` over the real [`AidenRemoteBotService`], the real idempotency ledger and the
//! real wire parsers. Only the application, photo and session ports are in memory, as in TS.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::avatar_store::{
    BotAvatarApplicationMutation, BotAvatarAssetMetadata, BotAvatarContent, BotAvatarError, BotAvatarUploadRequest,
    BotAvatarView,
};
use aiden_bots::capability::shared::CapabilityError;
use aiden_bots::types::{
    BotAvatarAppearance, BotAvatarColor, BotAvatarShape, BotChatActivity, BotChatActivityLevel, BotChatActivityWording,
    BotCreateInput, BotDefinition, BotUpdateInput,
};
use aiden_json::{Object, Value, json};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::operations::{IdempotencyLedger, LedgerOptions};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{ServiceError, handles};
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::bot::{parse_bot_capability_catalog, parse_bot_detail, parse_bot_list};
use aiden_remote_server::bots::RemoteBotsHost;
use aiden_remote_server::bots::service::{
    AidenRemoteBotService, BotAccessChange, BotApplicationPort, BotAvatarPort, BotChatCreate, BotMessagingSwitch,
    BotProviderLease, BotProviderSelection, BotServiceError, BotServiceOptions, default_avatar, project_bot_summary,
};
use pretty_assertions::assert_eq;

const CATALOG_REVISION: &str = "catalog_revision_1";
const PROVIDER_ID: &str = "provider_opaque_1";
const MODEL_ID: &str = "model_opaque_1";

type BotResult<T> = Result<T, BotServiceError>;

fn catalog() -> Value {
    json!({
        "revision": CATALOG_REVISION,
        "providers": [{
            "id": PROVIDER_ID, "label": "Configured provider", "available": true,
            "models": [{ "id": MODEL_ID, "label": "Configured model", "available": true }],
        }],
        "fileScopes": [{ "id": "scope_bot_home", "label": "Bot folder", "available": true, "kind": "bot_home" }],
        "shellAvailable": true,
        "connections": [],
        "skills": [],
        "otherCapabilities": [],
        "notice": {
            "version": "bot-full-access-v1", "requiresAcknowledgement": false,
            "acceptedAt": "2026-08-23T00:00:00.000Z", "acceptedDecision": "continue_full",
        },
    })
}

/// `catalog()` with `supportsImages: false`, the shape a real catalog always carries.
fn catalog_with_images() -> Value {
    let mut value = catalog();
    let providers = value.as_object_mut().unwrap().get_mut("providers").unwrap().as_array_mut().unwrap();
    let models = providers[0].as_object_mut().unwrap().get_mut("models").unwrap().as_array_mut().unwrap();
    models[0].as_object_mut().unwrap().insert("supportsImages", false.into());
    value
}

fn full_access(bot_id: &str, revision: &str) -> Value {
    json!({
        "botId": bot_id, "accessMode": "full", "revision": revision, "policyEpoch": "policy_epoch_1",
        "summary": "Can use your Mac, shell, enabled connections, and skills.",
    })
}

fn full_update() -> Value {
    json!({ "accessMode": "full", "catalogRevision": CATALOG_REVISION, "confirmedForeground": true })
}

fn bot(id: &str) -> BotDefinition {
    BotDefinition {
        id: id.to_owned(),
        revision: format!("bot_revision_{id}"),
        name: "Planner".to_owned(),
        description: Some("Keeps projects moving".to_owned()),
        instructions: "Help plan projects.".to_owned(),
        avatar: BotAvatarAppearance { version: 1, shape: BotAvatarShape::Orb, color: BotAvatarColor::Sky },
        chat_activity: None,
        interruptions: None,
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
        created_at: 1_000,
        updated_at: 2_000,
    }
}

fn chat(id: &str, bot_id: &str, provider: Option<&str>, model: Option<&str>, created: i64, updated: i64) -> Object {
    let mut value = json!({
        "id": id, "botId": bot_id, "workspaceId": "managed_home_opaque", "title": "Planner",
        "createdAt": created, "updatedAt": updated, "messages": [],
    });
    let fields = value.as_object_mut().unwrap();
    if let Some(provider) = provider {
        fields.insert("providerId", provider.into());
    }
    if let Some(model) = model {
        fields.insert("model", model.into());
    }
    fields.clone()
}

type CreateError = Option<fn() -> BotServiceError>;

/// The TS `application` literal and the fixture's recorded effects.
#[derive(Default)]
struct World {
    bots: Mutex<Vec<BotDefinition>>,
    policies: Mutex<HashMap<String, Value>>,
    chats: Mutex<BTreeMap<String, Object>>,
    bot_sequence: AtomicUsize,
    chat_sequence: AtomicUsize,
    create_calls: AtomicUsize,
    deleted: Mutex<Vec<String>>,
    access_updates: Mutex<Vec<(String, bool)>>,
    resolved: Mutex<Vec<BotProviderSelection>>,
    notifications: Mutex<Vec<String>>,
    catalog_calls: Mutex<Vec<(String, Option<String>)>>,
    catalog_with_images: AtomicBool,
    create_error: Mutex<CreateError>,
    access_error: Mutex<CreateError>,
}

impl World {
    fn newest_chat(&self, bot_id: &str) -> Option<Object> {
        let time = |chat: &Object, key: &str| chat.get(key).and_then(Value::as_f64).unwrap_or(0.0) as i64;
        let mut matching: Vec<Object> = self
            .chats
            .lock()
            .unwrap()
            .values()
            .filter(|chat| chat.get("botId").and_then(Value::as_str) == Some(bot_id))
            .cloned()
            .collect();
        // Stable over the id order of the map, so ties keep the lowest id.
        matching.sort_by_key(|chat| std::cmp::Reverse((time(chat, "updatedAt"), time(chat, "createdAt"))));
        matching.into_iter().next()
    }

    fn notified(&self, entry: &str) -> bool {
        self.notifications.lock().unwrap().iter().any(|seen| seen == entry)
    }
}

impl BotApplicationPort for World {
    fn list(&self) -> BoxFut<'_, BotResult<Vec<BotDefinition>>> {
        Box::pin(async { Ok(self.bots.lock().unwrap().clone()) })
    }
    fn get<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, BotResult<Option<BotDefinition>>> {
        Box::pin(async move { Ok(self.bots.lock().unwrap().iter().find(|bot| bot.id == bot_id).cloned()) })
    }
    fn create_bot<'a>(
        &'a self,
        _audience_id: &'a str,
        input: BotCreateInput,
        _access: Option<Value>,
    ) -> BoxFut<'a, BotResult<BotDefinition>> {
        Box::pin(async move {
            self.create_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(error) = *self.create_error.lock().unwrap() {
                return Err(error());
            }
            let sequence = self.bot_sequence.fetch_add(1, Ordering::SeqCst) + 1;
            let id = format!("bot_{sequence}");
            let created = BotDefinition {
                revision: format!("bot_revision_{sequence}"),
                name: input.name,
                description: input.description,
                instructions: input.instructions,
                avatar: input.avatar,
                created_at: 3_000 + sequence as i64,
                updated_at: 3_000 + sequence as i64,
                ..bot(&id)
            };
            self.bots.lock().unwrap().push(created.clone());
            self.policies.lock().unwrap().insert(id.clone(), full_access(&id, "policy_revision_1"));
            Ok(created)
        })
    }
    fn update_bot(&self, input: BotUpdateInput) -> BoxFut<'_, BotResult<BotDefinition>> {
        Box::pin(async move {
            let mut bots = self.bots.lock().unwrap();
            let existing = bots.iter_mut().find(|bot| bot.id == input.id).expect("the Bot exists");
            if existing.revision != input.expected_revision {
                return Err(BotServiceError::RevisionConflict(existing.revision.clone()));
            }
            *existing = BotDefinition {
                revision: format!("{}_next", existing.revision),
                name: input.name,
                description: input.description,
                instructions: input.instructions,
                avatar: input.avatar,
                // Like the real store, an absent choice keeps the saved one.
                chat_activity: input.chat_activity.or(existing.chat_activity),
                accepts_bot_messages: input.accepts_bot_messages.or(existing.accepts_bot_messages),
                messages_other_bots: input.messages_other_bots.or(existing.messages_other_bots),
                updated_at: existing.updated_at + 1,
                ..existing.clone()
            };
            Ok(existing.clone())
        })
    }
    fn create_chat(&self, input: BotChatCreate) -> BoxFut<'_, BotResult<Object>> {
        Box::pin(async move {
            if let Some(current) = &input.assert_current {
                current()?;
            }
            let id = format!("chat_{}", self.chat_sequence.fetch_add(1, Ordering::SeqCst) + 1);
            let created = chat(&id, &input.bot_id, input.provider_id.as_deref(), input.model.as_deref(), 4_000, 4_000);
            self.chats.lock().unwrap().insert(id, created.clone());
            Ok(created)
        })
    }
    fn canonical_chat<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, BotResult<Option<Object>>> {
        Box::pin(async move { Ok(self.newest_chat(bot_id)) })
    }
    fn capability_catalog<'a>(&'a self, audience_id: &'a str, bot_id: Option<&'a str>) -> BoxFut<'a, BotResult<Value>> {
        Box::pin(async move {
            self.catalog_calls.lock().unwrap().push((audience_id.to_owned(), bot_id.map(str::to_owned)));
            let images = self.catalog_with_images.load(Ordering::SeqCst);
            Ok(if images { catalog_with_images() } else { catalog() })
        })
    }
    fn bot_access<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, BotResult<Value>> {
        Box::pin(async move { Ok(self.policies.lock().unwrap().get(bot_id).expect("a policy").clone()) })
    }
    fn update_bot_access(&self, change: BotAccessChange) -> BoxFut<'_, BotResult<Value>> {
        Box::pin(async move {
            self.access_updates.lock().unwrap().push((change.bot_id.clone(), change.no_wider_than_full));
            if let Some(error) = *self.access_error.lock().unwrap() {
                return Err(error());
            }
            let mut policies = self.policies.lock().unwrap();
            let current = policies[&change.bot_id].get("revision").and_then(Value::as_str).unwrap().to_owned();
            if current != change.expected_revision {
                return Err(BotServiceError::RevisionConflict(current));
            }
            let updated = full_access(&change.bot_id, &format!("{current}_next"));
            policies.insert(change.bot_id, updated.clone());
            Ok(updated)
        })
    }
    fn model_selection<'a>(&'a self, _audience_id: &'a str, bot_id: &'a str) -> BoxFut<'a, BotResult<Option<Value>>> {
        Box::pin(async move {
            let text = |chat: &Object, key: &str| chat.get(key).and_then(Value::as_str).map(str::to_owned);
            Ok(self
                .newest_chat(bot_id)
                .filter(|chat| text(chat, "providerId").as_deref() == Some("source-provider"))
                .filter(|chat| text(chat, "model").as_deref() == Some("source-model"))
                .map(|_| json!({ "providerId": PROVIDER_ID, "modelId": MODEL_ID })))
        })
    }
    fn supports_bot_mutation(&self) -> bool {
        true
    }
    fn with_bot_mutation<'a>(
        &'a self,
        _bot_id: &'a str,
        action: BoxFut<'a, BotResult<Value>>,
    ) -> BoxFut<'a, BotResult<Value>> {
        action
    }
}

struct Fixture {
    service: AidenRemoteBotService,
    world: Arc<World>,
}

fn fixture(initial: Vec<BotDefinition>) -> Fixture {
    fixture_with(initial, |_, _| {})
}

fn fixture_with(initial: Vec<BotDefinition>, configure: impl FnOnce(&mut BotServiceOptions, &Arc<World>)) -> Fixture {
    let world = Arc::new(World::default());
    world.bot_sequence.store(initial.len(), Ordering::SeqCst);
    *world.policies.lock().unwrap() =
        initial.iter().map(|bot| (bot.id.clone(), full_access(&bot.id, "policy_revision_1"))).collect();
    *world.bots.lock().unwrap() = initial;
    let mut options = BotServiceOptions::new(world.clone());
    let delete = world.clone();
    options.delete_bot = Some(Arc::new(move |bot_id| {
        let world = delete.clone();
        Box::pin(async move {
            world.bots.lock().unwrap().retain(|bot| bot.id != bot_id);
            world.deleted.lock().unwrap().push(bot_id);
            Ok(())
        })
    }));
    let resolve = world.clone();
    options.resolve_provider_model = Some(Arc::new(move |selection| {
        assert_eq!(selection.provider_id.as_deref(), Some(PROVIDER_ID));
        assert_eq!(selection.model_id.as_deref(), Some(MODEL_ID));
        resolve.resolved.lock().unwrap().push(selection);
        Box::pin(async { Ok(lease(None, None)) })
    }));
    let (bots, chats) = (world.clone(), world.clone());
    options.notify_bots_changed = Some(Arc::new(move |id| {
        bots.notifications.lock().unwrap().push(format!("bot:{}", id.unwrap_or("all")));
    }));
    options.notify_chats_changed = Some(Arc::new(move |id| {
        chats.notifications.lock().unwrap().push(format!("chat:{}", id.unwrap_or("all")));
    }));
    configure(&mut options, &world);
    Fixture { service: AidenRemoteBotService::new(options), world }
}

fn lease(
    assert_current: Option<aiden_remote_server::bots::service::AssertCurrent>,
    release: Option<Box<dyn FnOnce() + Send>>,
) -> BotProviderLease {
    BotProviderLease {
        provider_id: "source-provider".to_owned(),
        model: "source-model".to_owned(),
        assert_current,
        release,
    }
}

fn ledger(snapshot: Option<&Value>) -> IdempotencyLedger {
    let id = Arc::new(|| uuid::Uuid::new_v4().to_string());
    IdempotencyLedger::new(snapshot, LedgerOptions::new(Arc::new(handles::now_millis), id)).unwrap()
}

fn service_error<T: std::fmt::Debug>(result: HostResult<T>) -> ServiceError {
    result.unwrap_err().as_service_error()
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: HostResult<T>, code: ErrorCode) -> ServiceError {
    let error = service_error(result);
    assert_eq!(error.code, code);
    error
}

fn current_revision(error: &ServiceError) -> Option<&str> {
    error.details.as_ref()?.get("currentRevision")?.as_str()
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn ids(list: &Value) -> Vec<&str> {
    list.get("bots").unwrap().as_array().unwrap().iter().map(|bot| text(bot, "id").unwrap()).collect()
}

/// ts: Bot projection exposes semantic identity without private paths or credentials
#[test]
fn bot_projection_exposes_semantic_identity_without_private_paths_or_credentials() {
    let safe = bot("bot_safe");
    let projected = project_bot_summary(&safe, default_avatar(&safe), "ready", None, None).unwrap();
    let serialized = aiden_json::to_string(&projected);
    assert_eq!(text(&projected, "purpose"), Some("Keeps projects moving"));
    assert_eq!(text(&projected, "health"), Some("ready"));
    for private in ["workspace", "credential", "/Users/"] {
        assert!(!serialized.contains(private), "{private}");
    }
}

/// ts: a Bot summary carries issueCount only while it holds open issues, and an unreadable count never fails the list
#[tokio::test]
async fn a_bot_summary_carries_issue_count_only_while_it_holds_open_issues_and_an_unreadable_count_never_fails_the_list()
 {
    let app = fixture_with(vec![bot("bot_1"), bot("bot_2"), bot("bot_3")], |options, _| {
        options.issues = Some(Arc::new(|bot_id| {
            Box::pin(async move {
                match bot_id.as_str() {
                    "bot_3" => Err(HostError::msg("the issue file could not be read")),
                    "bot_1" => Ok(2),
                    _ => Ok(0),
                }
            })
        }));
    });
    let list = parse_bot_list(&app.service.list().await.unwrap()).unwrap();
    let counts: Vec<_> = list
        .get("bots")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| (text(bot, "id").unwrap(), bot.get("issueCount").and_then(Value::as_f64)))
        .collect();
    assert_eq!(counts, [("bot_1", Some(2.0)), ("bot_2", None), ("bot_3", None)]);
    let summary = app.service.summary_of("bot_1").await.unwrap();
    assert_eq!(summary.get("issueCount").and_then(Value::as_f64), Some(2.0));
}

/// ts: one Bot the Remote contract can't carry is left out of the list, and the others still reach every device
#[tokio::test]
async fn one_bot_the_remote_contract_cant_carry_is_left_out_of_the_list_and_the_others_still_reach_every_device() {
    let logged = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = logged.clone();
    let mut backwards = bot("bot_2");
    (backwards.created_at, backwards.updated_at) = (5_000, 4_000);
    let mut long = bot("bot_3");
    long.name = format!("Secret {}", "N".repeat(200));
    let app = fixture_with(vec![bot("bot_1"), backwards, long, bot("bot_4")], |options, _| {
        options.log = Some(Arc::new(move |line, error| sink.lock().unwrap().push(format!("{line} {error}"))));
    });
    let list = parse_bot_list(&app.service.list().await.unwrap()).unwrap();
    assert_eq!(ids(&list), ["bot_1", "bot_4"]);
    let logged = logged.lock().unwrap();
    assert_eq!(logged.len(), 2, "each Bot left out is logged once");
    assert!(logged.iter().any(|line| line.contains("bot_2")) && logged.iter().any(|line| line.contains("bot_3")));
    assert!(logged.iter().all(|line| !line.contains("Secret")), "the log names the Bot by id, never by its fields");
}

/// ts: a Bot whose summary can't be read right now fails the list rather than leaving that Bot out
#[tokio::test]
async fn a_bot_whose_summary_cant_be_read_right_now_fails_the_list_rather_than_leaving_that_bot_out() {
    let failing = Arc::new(AtomicBool::new(true));
    let logged = Arc::new(AtomicUsize::new(0));
    let (busy, sink) = (failing.clone(), logged.clone());
    let app = fixture_with(vec![bot("bot_1"), bot("bot_2"), bot("bot_3")], |options, _| {
        options.log = Some(Arc::new(move |_, _| {
            sink.fetch_add(1, Ordering::SeqCst);
        }));
        // The batch misses bot_2, whose own read then fails while the store is busy.
        options.session_states = Some(Arc::new(move |ids| {
            let busy = busy.load(Ordering::SeqCst);
            Box::pin(async move {
                let single = ids.len() == 1;
                if single && ids[0] == "bot_2" && busy {
                    return Err(HostError::msg("resource busy"));
                }
                Ok(ids.into_iter().filter(|id| single || id != "bot_2").map(|id| (id, "idle".to_owned())).collect())
            })
        }));
    });
    let error = app.service.list().await.unwrap_err();
    assert!(error.to_string().contains("resource busy"), "{error}");
    assert_eq!(logged.load(Ordering::SeqCst), 0, "a read failure is not a contract problem");
    failing.store(false, Ordering::SeqCst);
    let list = parse_bot_list(&app.service.list().await.unwrap()).unwrap();
    assert_eq!(ids(&list), ["bot_1", "bot_2", "bot_3"]);
}

#[derive(Default)]
struct Photos {
    asset: Mutex<Option<BotAvatarAssetMetadata>>,
    puts: AtomicUsize,
    deletes: AtomicUsize,
}

impl BotAvatarPort for Photos {
    fn view<'a>(
        &'a self,
        _bot_id: &'a str,
        semantic: BotAvatarAppearance,
    ) -> BoxFut<'a, Result<BotAvatarView, BotAvatarError>> {
        Box::pin(async move { Ok(BotAvatarView { semantic, asset: self.asset.lock().unwrap().clone() }) })
    }
    fn put(
        &self,
        _mutation: BotAvatarApplicationMutation,
        _upload: BotAvatarUploadRequest,
    ) -> BoxFut<'_, Result<BotAvatarAssetMetadata, BotAvatarError>> {
        Box::pin(async {
            self.puts.fetch_add(1, Ordering::SeqCst);
            let asset = BotAvatarAssetMetadata {
                asset_revision: format!("avatar_revision_{}", "a".repeat(32)),
                mime_type: "image/png".to_owned(),
                width: 512,
                height: 512,
                byte_size: 5,
            };
            *self.asset.lock().unwrap() = Some(asset.clone());
            Ok(asset)
        })
    }
    fn delete(&self, _mutation: BotAvatarApplicationMutation) -> BoxFut<'_, Result<(), BotAvatarError>> {
        Box::pin(async {
            self.deletes.fetch_add(1, Ordering::SeqCst);
            *self.asset.lock().unwrap() = None;
            Ok(())
        })
    }
    fn content<'a>(
        &'a self,
        _bot_id: &'a str,
        asset_revision: &'a str,
    ) -> BoxFut<'a, Result<BotAvatarContent, BotAvatarError>> {
        Box::pin(async move {
            let asset = self.asset.lock().unwrap().clone().filter(|asset| asset.asset_revision == asset_revision);
            let metadata = asset.ok_or_else(|| BotAvatarError::Unavailable("missing".to_owned()))?;
            Ok(BotAvatarContent { metadata, bytes: b"hello".to_vec() })
        })
    }
}

/// ts: Remote Bot inbox and avatar adapter stay device-scoped, mutation-gated, and idempotent
#[tokio::test]
async fn remote_bot_inbox_and_avatar_adapter_stay_device_scoped_mutation_gated_and_idempotent() {
    let photos = Arc::new(Photos::default());
    let app = fixture_with(vec![bot("bot_1")], |options, _| {
        options.avatar = Some(photos.clone());
        options.inbox = Some(Arc::new(|device_id, query| {
            Box::pin(async move {
                Ok(json!({ "conversations": [{
                    "chatId": "chat_1", "botId": "bot_1", "title": text(&query, "query").unwrap_or("Inbox"),
                    "activityState": "waiting_for_approval", "canRespondToApproval": device_id == "device_1",
                    "createdAt": "1970-01-01T00:00:01.000Z", "updatedAt": "1970-01-01T00:00:02.000Z",
                    "revision": "chat_revision_1",
                }] }))
            })
        }));
    });
    let service = &app.service;
    let inbox = service.list_conversations("device_1", &json!({ "query": "Plan this week" })).await.unwrap();
    let first = &inbox.get("conversations").unwrap().as_array().unwrap()[0];
    assert_eq!(text(first, "title"), Some("Plan this week"));
    assert_eq!(first.get("canRespondToApproval").and_then(Value::as_bool), Some(true));

    let upload = json!({ "mimeType": "image/png", "data": "aGVsbG8=" });
    let (revision, key) = ("bot_revision_bot_1", "avatar-idempotency-key-0001");
    let first = service.put_avatar("device_1", "bot_1", revision, key, &upload).await.unwrap();
    let replay = service.put_avatar("device_1", "bot_1", revision, key, &upload).await.unwrap();
    assert_eq!(replay, first);
    assert_eq!(photos.puts.load(Ordering::SeqCst), 1);
    let other = json!({ "mimeType": "image/png", "data": "d29ybGQ=" });
    refused(service.put_avatar("device_1", "bot_1", revision, key, &other).await, ErrorCode::IdempotencyConflict);
    refused(
        service.put_avatar("device_2", "bot_1", revision, "avatar-idempotency-key-race-01", &upload).await,
        ErrorCode::RevisionConflict,
    );
    assert_eq!(photos.puts.load(Ordering::SeqCst), 1);
    let asset_revision = text(&first, "assetRevision").unwrap();
    assert_eq!(service.avatar_content("bot_1", asset_revision).await.unwrap().bytes, b"hello");
    let fallback = service.delete_avatar("bot_1", asset_revision).await.unwrap();
    assert!(fallback.get("avatar").unwrap().get("asset").is_none());
    assert_eq!(photos.deletes.load(Ordering::SeqCst), 1);
    refused(
        service.put_avatar("device_1", "bot_1", "stale_revision", "avatar-idempotency-key-0002", &upload).await,
        ErrorCode::RevisionConflict,
    );
}

/// ts: complete Remote Bot flow is exact, idempotent, revisioned, and Bot-classified
#[tokio::test]
async fn complete_remote_bot_flow_is_exact_idempotent_revisioned_and_bot_classified() {
    let app = fixture(vec![]);
    let service = &app.service;
    let request = json!({
        "name": "Researcher", "purpose": "Finds useful context", "instructions": "Research carefully.",
        "openingGreeting": "What should I research?", "avatar": { "version": 1, "shape": "orb", "color": "lilac" },
        "access": full_update(),
    });
    let created = service.create("device_1", "bot-create-key-0001", &request).await.unwrap();
    let replay = service.create("device_1", "bot-create-key-0001", &request).await.unwrap();
    assert_eq!(replay, created);
    assert_eq!(app.world.create_calls.load(Ordering::SeqCst), 1);
    assert_eq!(text(&created, "instructions"), Some("Research carefully."));

    // Older phones still send the retired greeting: it is accepted, ignored and never emitted.
    assert!(created.get("openingGreeting").is_none());
    let id = text(&created, "id").unwrap();
    let patch = json!({ "purpose": "Researches selected topics", "openingGreeting": "" });
    let updated = service.update_identity(id, text(&created, "revision").unwrap(), &patch, "device_1").await.unwrap();
    assert_eq!(text(&updated, "purpose"), Some("Researches selected topics"));
    assert!(updated.get("openingGreeting").is_none());
    let revision = text(&updated, "revision").unwrap();
    let greeting =
        service.update_identity(id, revision, &json!({ "openingGreeting": "Hi there!" }), "device_1").await.unwrap();
    assert_eq!(text(&greeting, "revision"), Some(revision), "a greeting-only patch changes nothing");
    assert!(greeting.get("openingGreeting").is_none());
    refused(
        service.update_identity(id, revision, &json!({ "openingGreeting": 42 }), "device_1").await,
        ErrorCode::InvalidRequest,
    );

    let choice = json!({ "providerId": PROVIDER_ID, "modelId": MODEL_ID });
    let chat = service.create_chat("device_1", id, "bot-chat-key-0001", &choice).await.unwrap();
    assert_eq!(text(&chat, "botId"), Some(id));
    assert_eq!(text(&chat, "providerId"), Some("source-provider"));
    assert_eq!(text(&chat, "modelId"), Some("source-model"));
    assert_eq!(app.world.resolved.lock().unwrap().len(), 1);
    let replayed = service.create_chat("device_1", id, "bot-chat-key-0001", &choice).await.unwrap();
    let stale = json!({ "providerId": "stale-provider", "modelId": "stale-model" });
    let reopened = service.create_chat("device_1", id, "bot-chat-key-0002", &stale).await.unwrap();
    assert_eq!(text(&replayed, "id"), text(&chat, "id"));
    assert_eq!(text(&reopened, "id"), text(&chat, "id"));
    assert_eq!(app.world.chats.lock().unwrap().len(), 1);
    assert_eq!(app.world.resolved.lock().unwrap().len(), 1);
    assert_eq!(service.get(id, "device_1").await.unwrap().get("modelSelection"), Some(&choice));

    // Deleting erases the Bot; a stale If-Match is refused and changes nothing.
    refused(service.delete(id, "stale_revision").await, ErrorCode::RevisionConflict);
    assert_eq!(text(&service.get(id, "device_1").await.unwrap(), "revision"), Some(revision));
    assert!(app.world.notified(&format!("bot:{id}")));
    assert!(app.world.notified(&format!("chat:{}", text(&chat, "id").unwrap())));
    service.delete(id, revision).await.unwrap();
    assert_eq!(*app.world.deleted.lock().unwrap(), [id]);
    refused(service.get(id, "device_1").await, ErrorCode::NotFound);
}

/// ts: a durable legacy chat replay reconciles to the current canonical Bot chat
#[tokio::test]
async fn a_durable_legacy_chat_replay_reconciles_to_the_current_canonical_bot_chat() {
    let idempotency = ledger(None);
    let shared = idempotency.clone();
    let request = json!({ "providerId": PROVIDER_ID, "modelId": MODEL_ID });
    let before = fixture_with(vec![bot("bot_1")], |options, _| options.idempotency = Some(shared));
    let key = "bot-chat-legacy-replay-01";
    let historical = before.service.create_chat("device_1", "bot_1", key, &request).await.unwrap();

    let restored = ledger(Some(&idempotency.snapshot().unwrap()));
    let restarted = fixture_with(vec![bot("bot_1")], |options, _| options.idempotency = Some(restored));
    let id = text(&historical, "id").unwrap();
    let (provider, model) = (text(&historical, "providerId"), text(&historical, "modelId"));
    {
        let mut chats = restarted.world.chats.lock().unwrap();
        chats.insert(id.to_owned(), chat(id, "bot_1", provider, model, 4_000, 4_000));
        let current = chat("chat_current", "bot_1", Some("source-provider"), Some("source-model"), 5_000, 6_000);
        chats.insert("chat_current".to_owned(), current);
    }
    let replay = restarted.service.create_chat("device_1", "bot_1", key, &request).await.unwrap();
    let repeated = restarted.service.create_chat("device_1", "bot_1", key, &request).await.unwrap();
    assert_eq!(text(&replay, "id"), Some("chat_current"));
    assert_eq!(text(&replay, "botId"), Some("bot_1"));
    assert_eq!(repeated, replay);
    assert_eq!(restarted.world.resolved.lock().unwrap().len(), 0);
}

/// ts: an invalidated provider inventory lease publishes neither Full nor Custom Bot chat state
#[tokio::test]
async fn an_invalidated_provider_inventory_lease_publishes_neither_full_nor_custom_bot_chat_state() {
    for access_mode in ["full", "custom"] {
        let released = Arc::new(AtomicUsize::new(0));
        let bot_id = format!("bot_{access_mode}");
        let app = fixture_with(vec![bot(&bot_id)], |options, _| {
            let released = released.clone();
            options.resolve_provider_model = Some(Arc::new(move |selection| {
                assert_eq!(selection.provider_id.as_deref(), Some(PROVIDER_ID));
                assert_eq!(selection.model_id.as_deref(), Some(MODEL_ID));
                let released = released.clone();
                Box::pin(async move {
                    let stale: aiden_remote_server::bots::service::AssertCurrent = Arc::new(|| {
                        let message = "Provider inventory changed before publication.";
                        Err(ServiceError::new(ErrorCode::OperationStale, message, 409).retryable().into())
                    });
                    let release = Box::new(move || {
                        released.fetch_add(1, Ordering::SeqCst);
                    });
                    Ok(lease(Some(stale), Some(release)))
                })
            }));
        });
        if access_mode == "custom" {
            let policy = json!({
                "botId": bot_id.as_str(), "accessMode": "custom", "revision": "policy_revision_custom",
                "policyEpoch": "policy_epoch_custom", "summary": "Custom",
                "custom": {
                    "providerId": PROVIDER_ID, "modelId": MODEL_ID, "fileScopeIds": ["scope_bot_home"],
                    "shellEnabled": false, "connectionIds": [], "skillIds": [], "otherCapabilityIds": [],
                },
            });
            app.world.policies.lock().unwrap().insert(bot_id.clone(), policy);
        }
        let choice = json!({ "providerId": PROVIDER_ID, "modelId": MODEL_ID });
        let key = format!("inventory-stale-{access_mode}-key");
        refused(app.service.create_chat("device_1", &bot_id, &key, &choice).await, ErrorCode::OperationStale);
        assert!(app.world.chats.lock().unwrap().is_empty());
        assert_eq!(released.load(Ordering::SeqCst), 1);
        assert!(!app.world.notifications.lock().unwrap().iter().any(|entry| entry.starts_with("chat:")));
    }
}

/// ts: an omitted first-chat pair inherits Bot authority without resolving a new default
#[tokio::test]
async fn an_omitted_first_chat_pair_inherits_bot_authority_without_resolving_a_new_default() {
    let app = fixture_with(vec![bot("bot_saved_model")], |options, _| {
        options.resolve_provider_model =
            Some(Arc::new(|_| panic!("An omitted pair must not resolve the current global default.")));
    });
    let chat =
        app.service.create_chat("device_1", "bot_saved_model", "inherit-saved-model-key", &json!({})).await.unwrap();
    assert_eq!(text(&chat, "botId"), Some("bot_saved_model"));
    assert_eq!(app.world.resolved.lock().unwrap().len(), 0);
}

/// ts: a phone cannot set a Bot's chat activity through the identity patch, and the Bot's detail does not carry it
#[tokio::test]
async fn a_phone_cannot_set_a_bots_chat_activity_through_the_identity_patch_and_the_bots_detail_does_not_carry_it() {
    let app = fixture(vec![bot("bot_1")]);
    let detail = app.service.get("bot_1", "device_1").await.unwrap();
    let patch = json!({ "chatActivity": { "level": "summary", "wording": "follows" } });
    let revision = text(&detail, "revision").unwrap();
    refused(app.service.update_identity("bot_1", revision, &patch, "device_1").await, ErrorCode::InvalidRequest);
    assert!(detail.get("chatActivity").is_none());
}

/// ts: stale identity and policy revisions return authoritative conflicts
#[tokio::test]
async fn stale_identity_and_policy_revisions_return_authoritative_conflicts() {
    let app = fixture(vec![bot("bot_1")]);
    let detail = app.service.get("bot_1", "device_1").await.unwrap();
    let renamed =
        app.service.update_identity("bot_1", "stale_revision", &json!({ "name": "Changed" }), "device_1").await;
    let error = refused(renamed, ErrorCode::RevisionConflict);
    assert_eq!(current_revision(&error), text(&detail, "revision"));
    let access = app.service.update_access("device_1", "bot_1", "stale_policy", &full_update()).await;
    let error = refused(access, ErrorCode::RevisionConflict);
    assert_eq!(current_revision(&error), Some("policy_revision_1"));
}

/// ts: a paired device's access change asks the Mac never to widen a Full Bot's web access
#[tokio::test]
async fn a_paired_devices_access_change_asks_the_mac_never_to_widen_a_full_bots_web_access() {
    let app = fixture(vec![bot("bot_1")]);
    app.service.update_access("device_1", "bot_1", "policy_revision_1", &full_update()).await.unwrap();
    assert_eq!(*app.world.access_updates.lock().unwrap(), [("bot_1".to_owned(), true)]);
}

/// ts: stale capability validation maps to a retryable operation conflict
#[tokio::test]
async fn stale_capability_validation_maps_to_a_retryable_operation_conflict() {
    let app = fixture(vec![bot("bot_1")]);
    // Through the store's own error, as the desktop port converts it.
    *app.world.access_error.lock().unwrap() = Some(|| {
        let message = "Internal inventory details must not cross the Remote boundary.";
        CapabilityError::Validation(message.into()).into()
    });
    let result = app.service.update_access("device_1", "bot_1", "policy_revision_1", &full_update()).await;
    let error = refused(result, ErrorCode::OperationStale);
    assert_eq!(error.status, 409);
    assert!(error.retryable);
    assert!(!error.message.contains("Internal inventory details"));
}

/// ts: a Bot create that loses every inventory race asks the phone to retry, not to review choices
#[tokio::test]
async fn a_bot_create_that_loses_every_inventory_race_asks_the_phone_to_retry_not_to_review_choices() {
    let app = fixture(vec![]);
    *app.world.create_error.lock().unwrap() = Some(|| BotServiceError::InventoryLeaseInvalid);
    let request = json!({
        "name": "Chief", "purpose": "", "instructions": "Keep my week on track.",
        "avatar": { "version": 1, "shape": "orb", "color": "sky" },
    });
    let error =
        refused(app.service.create("device_1", "bot-create-key-0003", &request).await, ErrorCode::OperationStale);
    assert!(error.retryable);
    assert_eq!(error.message, "Aiden couldn't create this Bot. Try again.");
}

/// ts: unknown fields and private capability material fail before application effects
#[tokio::test]
async fn unknown_fields_and_private_capability_material_fail_before_application_effects() {
    let app = fixture(vec![]);
    let request = json!({
        "name": "Unsafe", "purpose": "", "instructions": "No",
        "avatar": { "version": 1, "shape": "orb", "color": "sky" },
        "access": {
            "accessMode": "full", "catalogRevision": CATALOG_REVISION, "confirmedForeground": true,
            "credentialFingerprint": "secret",
        },
    });
    refused(app.service.create("device_1", "bot-create-key-0002", &request).await, ErrorCode::InvalidRequest);
    assert_eq!(app.world.create_calls.load(Ordering::SeqCst), 0);
    let chat = json!({ "providerId": PROVIDER_ID, "modelId": MODEL_ID, "workspacePath": "/Users/private" });
    refused(
        app.service.create_chat("device_1", "bot_missing", "bot-chat-key-0002", &chat).await,
        ErrorCode::InvalidRequest,
    );
}

/// ts: durable Bot idempotency publishes in-flight admission before mutation and replays
#[tokio::test]
async fn durable_bot_idempotency_publishes_in_flight_admission_before_mutation_and_replays() {
    let snapshots = Arc::new(Mutex::new(Vec::<Value>::new()));
    let sink = snapshots.clone();
    let first = fixture_with(vec![], |options, _| {
        options.persist_idempotency = Some(Arc::new(move |snapshot| {
            let sink = sink.clone();
            Box::pin(async move {
                sink.lock().unwrap().push(snapshot);
                Ok(())
            })
        }));
    });
    let request = json!({
        "name": "Durable", "purpose": "Persists", "instructions": "Persist safely.",
        "avatar": { "version": 1, "shape": "orb", "color": "sky" }, "access": full_update(),
    });
    let created = first.service.create("device_1", "bot-durable-key-001", &request).await.unwrap();
    let snapshots = snapshots.lock().unwrap().clone();
    let states: Vec<_> = snapshots
        .iter()
        .map(|snapshot| text(&snapshot.get("entries").unwrap().as_array().unwrap()[0], "state").unwrap())
        .collect();
    assert_eq!(states, ["in_flight", "fulfilled"]);
    assert_eq!(first.world.create_calls.load(Ordering::SeqCst), 1);

    let restored = ledger(snapshots.last());
    let restarted = fixture_with(vec![], |options, _| options.idempotency = Some(restored));
    let replay = restarted.service.create("device_1", "bot-durable-key-001", &request).await.unwrap();
    assert_eq!(replay, created);
    assert_eq!(restarted.world.create_calls.load(Ordering::SeqCst), 0);
}

/// ts: Remote catalog preserves the strict optional global Skills gate
#[test]
fn remote_catalog_preserves_the_strict_optional_global_skills_gate() {
    let mut saved = catalog_with_images();
    let skills = json!([{ "id": "skill:saved", "label": "Saved skill", "available": false }]);
    saved.as_object_mut().unwrap().insert("skills", skills);
    let with = |enabled: Value| {
        let mut catalog = saved.clone();
        catalog.as_object_mut().unwrap().insert("skillsEnabled", enabled);
        parse_bot_capability_catalog(&catalog)
    };
    assert!(parse_bot_capability_catalog(&saved).unwrap().get("skillsEnabled").is_none());
    for enabled in [false, true] {
        let parsed = with(enabled.into()).unwrap();
        assert_eq!(parsed.get("skillsEnabled").and_then(Value::as_bool), Some(enabled));
    }
    for invalid in [Value::Null, json!("false"), json!(0), json!({}), json!([])] {
        let error = with(invalid).unwrap_err();
        assert!(error.message().contains("skillsEnabled"), "{}", error.message());
    }
}

/// ts: Remote targeted catalogs validate Bot ownership before forwarding the audience and target
#[tokio::test]
async fn remote_targeted_catalogs_validate_bot_ownership_before_forwarding_the_audience_and_target() {
    let app = fixture(vec![bot("bot_owned")]);
    app.world.catalog_with_images.store(true, Ordering::SeqCst);
    app.service.capability_catalog("device_authorized", Some("bot_owned")).await.unwrap();
    let expected = [("device_authorized".to_owned(), Some("bot_owned".to_owned()))];
    assert_eq!(*app.world.catalog_calls.lock().unwrap(), expected);
    let missing = app.service.capability_catalog("device_authorized", Some("bot_missing")).await;
    assert_eq!(refused(missing, ErrorCode::NotFound).status, 404);
    assert_eq!(*app.world.catalog_calls.lock().unwrap(), expected);
}

/// ts: a phone saves Chat activity with PATCH only where bot-activity-v1 is wired
#[tokio::test]
async fn a_phone_saves_chat_activity_with_patch_only_where_bot_activity_v1_is_wired() {
    let wired = fixture_with(vec![bot("bot_1")], |options, _| options.chat_activity = true);
    let service = &wired.service;
    let before = service.get("bot_1", "device_1").await.unwrap();
    let default = json!({ "level": "quiet", "wording": "follows" });
    assert_eq!(before.get("chatActivity"), Some(&default), "a Bot that never chose reads as the default");

    let choice = json!({ "level": "summary", "wording": "thinking" });
    let patch = json!({ "chatActivity": choice.clone() });
    let saved = service.update_identity("bot_1", text(&before, "revision").unwrap(), &patch, "device_1").await.unwrap();
    assert_eq!(saved.get("chatActivity"), Some(&choice));
    assert_ne!(text(&saved, "revision"), text(&before, "revision"));
    assert_eq!(text(&saved, "name"), text(&before, "name"), "only the choice changed");
    assert_eq!(service.get("bot_1", "device_1").await.unwrap().get("chatActivity"), Some(&choice));

    let rename = json!({ "name": "Renamed" });
    let renamed =
        service.update_identity("bot_1", text(&saved, "revision").unwrap(), &rename, "device_1").await.unwrap();
    assert_eq!(renamed.get("chatActivity"), Some(&choice), "an absent value keeps the stored choice");

    for invalid in [
        json!({ "level": "verbose", "wording": "follows" }),
        json!({ "level": "quiet" }),
        json!({ "level": "quiet", "wording": "follows", "extra": true }),
    ] {
        let patch = json!({ "chatActivity": invalid });
        let revision = text(&renamed, "revision").unwrap();
        refused(service.update_identity("bot_1", revision, &patch, "device_1").await, ErrorCode::InvalidRequest);
    }
}

/// ts: a Mac without bot-activity-v1 neither shows nor accepts chatActivity
#[tokio::test]
async fn a_mac_without_bot_activity_v1_neither_shows_nor_accepts_chat_activity() {
    let chat_activity =
        Some(BotChatActivity { level: BotChatActivityLevel::Detailed, wording: BotChatActivityWording::Follows });
    let older = fixture(vec![BotDefinition { chat_activity, ..bot("bot_1") }]);
    let detail = older.service.get("bot_1", "device_1").await.unwrap();
    assert!(detail.get("chatActivity").is_none());
    let patch = json!({ "chatActivity": { "level": "summary", "wording": "follows" } });
    let revision = text(&detail, "revision").unwrap();
    refused(older.service.update_identity("bot_1", revision, &patch, "device_1").await, ErrorCode::InvalidRequest);
}

/// ts: a Bot the person paused reads paused, with its flag, on every Bot read; other Bots carry neither
#[tokio::test]
async fn a_bot_the_person_paused_reads_paused_with_its_flag_on_every_bot_read_other_bots_carry_neither() {
    let host = fixture_with(vec![bot("bot_1"), bot("bot_2")], |options, _| {
        options.session_states = Some(Arc::new(|ids| {
            Box::pin(async move {
                let state = |id: &str| if id == "bot_1" { "paused" } else { "idle" };
                Ok(ids.into_iter().map(|id| (id.clone(), state(&id).to_owned())).collect())
            })
        }));
    });
    let wire = |value: &Value| aiden_json::parse(&aiden_json::to_string(value)).unwrap();
    let paused = |value: &Value| value.get("paused").and_then(Value::as_bool);
    let list = parse_bot_list(&wire(&host.service.list().await.unwrap())).unwrap();
    let rows: Vec<_> = list
        .get("bots")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| (text(bot, "id").unwrap(), text(bot, "sessionState"), paused(bot)))
        .collect();
    assert_eq!(rows, [("bot_1", Some("paused"), Some(true)), ("bot_2", Some("idle"), None)]);
    let detail = parse_bot_detail(&wire(&host.service.get("bot_1", "device_1").await.unwrap())).unwrap();
    assert_eq!((text(&detail, "sessionState"), paused(&detail)), (Some("paused"), Some(true)));
    assert!(host.service.get("bot_2", "device_1").await.unwrap().get("paused").is_none());
    assert_eq!(paused(&host.service.summary_of("bot_1").await.unwrap()), Some(true));
}

struct Switch {
    enabled: AtomicBool,
    writes: Mutex<Vec<bool>>,
}

impl BotMessagingSwitch for Switch {
    fn enabled(&self) -> BoxFut<'_, HostResult<bool>> {
        Box::pin(async { Ok(self.enabled.load(Ordering::SeqCst)) })
    }
    fn set_enabled(&self, value: bool) -> BoxFut<'_, HostResult<bool>> {
        Box::pin(async move {
            self.writes.lock().unwrap().push(value);
            self.enabled.store(value, Ordering::SeqCst);
            Ok(value)
        })
    }
}

/// ts: a messaging patch changes only its selected switch and global setting writes once
#[tokio::test]
async fn a_messaging_patch_changes_only_its_selected_switch_and_global_setting_writes_once() {
    let switch = Arc::new(Switch { enabled: AtomicBool::new(true), writes: Mutex::default() });
    let initial = BotDefinition { messages_other_bots: Some(false), ..bot("bot_1") };
    let app = fixture_with(vec![initial], |options, _| options.messaging = Some(switch.clone()));
    let service = &app.service;
    let before = service.get("bot_1", "device_1").await.unwrap();
    assert_eq!(before.get("botMessaging"), Some(&json!({ "receive": true, "send": false })));
    let patch = json!({ "botMessaging": { "receive": false } });
    let updated =
        service.update_identity("bot_1", text(&before, "revision").unwrap(), &patch, "device_1").await.unwrap();
    assert_eq!(updated.get("botMessaging"), Some(&json!({ "receive": false, "send": false })));
    assert_eq!(text(&updated, "name"), text(&before, "name"));
    assert_eq!(text(&updated, "instructions"), text(&before, "instructions"));
    assert_eq!(app.world.bots.lock().unwrap()[0].accepts_bot_messages, Some(false));
    assert_eq!(service.list().await.unwrap().get("messaging"), Some(&json!({ "enabled": true })));
    assert_eq!(service.update_messaging(&json!({ "enabled": false })).await.unwrap(), json!({ "enabled": false }));
    assert_eq!(*switch.writes.lock().unwrap(), [false]);
    assert_eq!(service.list().await.unwrap().get("messaging"), Some(&json!({ "enabled": false })));
    service.update_messaging(&json!({ "enabled": "false" })).await.unwrap_err();
    assert_eq!(*switch.writes.lock().unwrap(), [false]);
    let unwired = fixture(vec![bot("bot_1")]);
    let patch = json!({ "botMessaging": { "send": false } });
    unwired.service.update_identity("bot_1", "bot_revision_bot_1", &patch, "device_1").await.unwrap_err();
}
