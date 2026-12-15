//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The Bot routes of the router suite: `App` is the TS `fixture(...)`, and the recording ports
//! stand in for the same dependencies the TS cases pass as object literals. The router, its
//! parsers, its projections and the device negotiation are always the real ones. The chat, link,
//! spending and simulator cases are in `aiden_remote_router_v05_hosts.rs`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions, is_attachment_id};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::ports::HostFeedPort;
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::bot::{BOT_STARTER_INSTRUCTIONS, parse_bot_create_request, parse_bot_list};
use aiden_remote_proto::limits::MAX_SERVER_FEATURES;
use aiden_remote_server::bots::{BotNeedsYouFn, BotRecency, BotRecencyFn, RemoteBotsExtensions};
use aiden_remote_server::http::{Reply, ReplyBody};
use aiden_remote_server::router::{BodySource, RouterExtensions};
use pretty_assertions::assert_eq;

use crate::bots_fixture::Port;
use crate::support::{App, DEVICE, Options, calls_with, error_code, fixture_file};

const BOT_57: &str = "bot:00000000-0000-4000-8000-000000000057";
const HANDOFF_WAIT: &str = "4f9c2d1e-7a3b-4c5d-9e8f-0a1b2c3d4e5f";
const CONTROLS: &[&str] = &["server:read", "bot:read", "bot:write"];
const FULL: &[&str] = &["server:read", "bot:read", "bot:write", "chat:read", "chat:write"];

/// What the host's Bot registry carries beyond the plain Bot.
#[derive(Debug, Clone, Copy, Default)]
pub struct Registry {
    pub chat_activity: bool,
    pub messaging: bool,
    pub paused: bool,
    pub issue_count: Option<u32>,
}

fn insert(value: &mut Value, entries: &Value) {
    let record = value.as_object_mut().unwrap();
    for (key, entry) in entries.as_object().unwrap() {
        record.insert(key.clone(), entry.clone());
    }
}

/// `botDetail` of the TS fixture.
fn bot_detail(registry: Registry, bot_id: &str, revision: &str) -> Value {
    let mut bot = json!({
        "id": bot_id, "name": "Planner", "purpose": "Keeps projects moving",
        "instructions": "Help plan projects.",
        "avatar": {"semantic": {"version": 1, "shape": "orb", "color": "sky"}},
        "health": "ready",
        "access": {
            "botId": bot_id, "accessMode": "full", "revision": "bot_policy_revision_1",
            "policyEpoch": "bot_policy_epoch_1",
            "summary": "Can use your Mac, shell, enabled connections, and skills.",
        },
        "createdAt": "1970-01-01T00:00:01.000Z", "updatedAt": "1970-01-01T00:00:02.000Z",
        "revision": revision,
    });
    if registry.paused {
        insert(&mut bot, &json!({"sessionState": "paused", "paused": true}));
    }
    if registry.messaging {
        insert(&mut bot, &json!({"botMessaging": {"receive": true, "send": true}}));
    }
    if let Some(count) = registry.issue_count {
        insert(&mut bot, &json!({"issueCount": count}));
    }
    if registry.chat_activity {
        insert(&mut bot, &json!({"chatActivity": {"level": "summary", "wording": "follows"}}));
    }
    bot
}

/// The TS fixture's `bots` object.
pub fn registry_port(registry: Registry) -> Arc<Port> {
    let mut supports = vec!["delete", "conversations", "avatars"];
    if registry.chat_activity {
        supports.push("chatActivity");
    }
    if registry.messaging {
        supports.push("messaging");
    }
    Port::new(&supports, move |name, args| {
        let text = |index: usize| args.get_index(index).and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(match name {
            "list" => {
                let mut summary = bot_detail(registry, "bot-1", "bot_revision_1");
                let record = summary.as_object_mut().unwrap();
                for detail in ["instructions", "access", "botMessaging", "chatActivity"] {
                    record.remove(detail);
                }
                let mut list = json!({"bots": [summary], "maxBots": 256});
                if registry.messaging {
                    insert(&mut list, &json!({"messaging": {"enabled": true}}));
                }
                list
            }
            "get" | "deleteAvatar" => bot_detail(registry, &text(0), "bot_revision_1"),
            "create" => bot_detail(registry, "bot-1", "bot_revision_1"),
            "updateIdentity" => bot_detail(registry, &text(0), "bot_revision_2"),
            "updateMessaging" => args.get_index(0).cloned().unwrap(),
            "capabilityCatalog" => {
                let bot = text(1);
                if bot == "bot-missing" {
                    return Err(HostError::service(ErrorCode::NotFound, "This Bot no longer exists.", 404));
                }
                let saved = json!({"id": format!("skill_saved_{bot}"), "label": "Saved skill", "available": false});
                json!({
                    "revision": "bot_catalog_revision_1", "providers": [], "fileScopes": [], "shellAvailable": true,
                    "connections": [], "skills": if bot.is_empty() { json!([]) } else { json!([saved]) },
                    "skillsEnabled": false, "otherCapabilities": [],
                })
            }
            "updateAccess" => json!({
                "botId": text(1), "accessMode": "full", "revision": "bot_policy_revision_2",
                "policyEpoch": "bot_policy_epoch_1",
                "summary": "Can use your Mac, shell, enabled connections, and skills.",
            }),
            "createChat" => json!({"id": "chat-1", "workspaceId": "workspace-1", "botId": text(1), "messages": []}),
            "listConversations" => json!({"conversations": [{
                "chatId": "chat-1", "botId": "bot-1", "title": "Plan", "activityState": "waiting_for_approval",
                "canRespondToApproval": true, "createdAt": "1970-01-01T00:00:01.000Z",
                "updatedAt": "1970-01-01T00:00:02.000Z", "revision": "chat_revision_1",
            }]}),
            "putAvatar" => json!({
                "assetRevision": format!("avatar_revision_{}", "a".repeat(32)), "mimeType": "image/png",
                "width": 512, "height": 512, "byteSize": 7,
            }),
            "avatarContent" => json!({"mimeType": "image/png", "data": "pngdata"}),
            _ => json!({}),
        })
    })
}

/// The TS `recording…Sessions(seen, …)` services, as one recording port.
pub fn sessions(supports: &[&'static str]) -> Arc<Port> {
    Port::new(supports, session_answer)
}

fn session_answer(name: &str, args: &Value) -> HostResult<Value> {
    let text = |index: usize| args.get_index(index).and_then(Value::as_str).unwrap_or_default().to_owned();
    Ok(match name {
        "session" => json!({
            "botId": text(0), "epoch": "epoch_1", "seq": 0, "state": "idle", "interrupted": false,
            "entries": [], "hasOlder": false, "question": null, "approval": null,
        }),
        "olderEntries" => json!({"botId": text(0), "epoch": "epoch_1", "entries": [], "hasOlder": false}),
        "send" => json!({"submissionId": "sub_1", "deduped": false, "state": "idle", "interrupted": false}),
        "resume" | "dismiss" | "stop" | "unpause" => json!({"state": "idle", "interrupted": false}),
        "pause" => json!({"state": "paused", "interrupted": false}),
        "withdrawQueued" => json!({"submissionId": text(2), "outcome": "withdrawn"}),
        "answerQuestion" | "answerHandoff" => json!({"waitId": text(2)}),
        "openHandoffOnMac" => json!({"waitId": text(2), "opened": true}),
        "respondApproval" => json!({
            "approvalId": text(1), "decision": text(2), "resolvedAt": "2026-10-08T00:00:00.000Z",
        }),
        "listRoutines" => json!({"routines": []}),
        "requestConnection" => json!({"pluginId": "gmail", "name": "Gmail", "status": "sent"}),
        "presets" => json!({"presets": []}),
        "templates" => json!({"presets": [{"id": "chief", "version": 3}]}),
        // A preset tap that converges on an existing Bot returns it as the host stores it.
        "createFromPreset" => {
            let mut bot = bot_detail(Registry { paused: true, ..Registry::default() }, "bot-1", "bot_revision_1");
            let record = bot.as_object_mut().unwrap();
            record.remove("instructions");
            record.remove("access");
            json!({"created": false, "bot": bot})
        }
        "memory" => json!({
            "botId": text(0), "revision": "0".repeat(16), "readable": true, "memory": {}, "user": {}, "updatedAt": null,
        }),
        "editMemory" => json!({"ok": true}),
        "respondRoutineProposal" => json!({"status": "dismissed"}),
        "routineSuggestions" => json!({"suggestions": []}),
        "routineNotificationFeed" => json!({"notifications": [], "now": "2026-08-19T15:01:00.000Z"}),
        "sharedImage" => {
            if text(1) != "entry_2" {
                let message = "This image is no longer in the Bot's chat.";
                return Err(HostError::service(ErrorCode::NotFound, message, 404));
            }
            json!({"mimeType": "image/png", "base64": PNG_64})
        }
        "uploadAttachment" => json!({
            "id": format!("att_{}", "A".repeat(43)),
            "name": args.get_index(2).and_then(|body| body.get("name")).cloned().unwrap(),
            "mimeType": "text/plain", "kind": "text", "size": 2, "expiresAt": "2026-10-16T09:10:00.000Z",
        }),
        "answerAccessRequest" => json!({"answered": true}),
        "openIssueCount" => Value::from(1),
        "actIssue" => json!({"result": "done"}),
        "respondPlan" => json!({"planId": text(2), "status": "active"}),
        "respondSettingsChange" => json!({"changeId": "change-1", "status": "applied"}),
        "respondSkillProposal" => json!({"proposalId": "p", "status": "added"}),
        "respondLesson" => json!({"lessonId": "l", "status": "active"}),
        "removeLesson" => json!({"lessonId": "l", "status": "retired"}),
        "undoLearning" => json!({"changeId": "c", "undone": true}),
        "allowedList" | "allowedRemove" => json!({"botId": text(1), "entries": []}),
        _ => json!({}),
    })
}

const PNG_64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// `arguments[index]`.
pub trait Index {
    fn get_index(&self, index: usize) -> Option<&Value>;
}

impl Index for Value {
    fn get_index(&self, index: usize) -> Option<&Value> {
        self.as_array().and_then(|items| items.get(index))
    }
}

/// One TS `fixture({...})` with Bots.
pub struct Host {
    pub app: App,
    pub bots: Arc<Port>,
}

/// The Bot options of one `fixture({...})`.
#[derive(Default)]
pub struct Bots {
    pub registry: Registry,
    pub sessions: Option<Arc<Port>>,
    pub allowed: Option<Arc<Port>>,
    pub needs_you: Option<BotNeedsYouFn>,
    pub recency: Option<BotRecencyFn>,
    pub more: Option<Box<dyn FnOnce(&mut RouterExtensions)>>,
}

impl Bots {
    pub fn sessions(sessions: &Arc<Port>) -> Self {
        Self { sessions: Some(sessions.clone()), ..Self::default() }
    }
}

impl Host {
    /// A device that accepted the Bot vocabulary, holding `capabilities`.
    pub async fn new(capabilities: &[&'static str], bots: Bots) -> Self {
        Self::with(Options { accepts_bot: true, ..Options::with(capabilities) }, bots).await
    }

    pub async fn with(mut options: Options, bots: Bots) -> Self {
        let Bots { registry, sessions, allowed, needs_you, recency, more } = bots;
        let port = registry_port(registry);
        let wired = RemoteBotsExtensions {
            bots: Some(port.clone()),
            sessions: sessions.map(|port| port as _),
            allowed: allowed.map(|port| port as _),
            needs_you,
            recency,
            ..RemoteBotsExtensions::default()
        };
        options.extend = Some(Box::new(move |extensions| {
            extensions.bots = wired;
            if let Some(more) = more {
                more(extensions);
            }
        }));
        Self { app: App::new(options).await, bots: port }
    }

    pub async fn get(&self, path: &str) -> Reply {
        self.app.get(path).await
    }

    pub async fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&Value>) -> Reply {
        let request =
            headers.iter().fold(App::authed(method, path), |request, (name, value)| request.header(name, value));
        self.app
            .send(match body {
                Some(body) => request.json(body),
                None => request,
            })
            .await
    }

    /// `POST path` under `key` (no `Idempotency-Key` when empty).
    pub async fn post(&self, path: &str, key: &str, body: &Value) -> Reply {
        let keyed = [("idempotency-key", key)];
        self.send("POST", path, if key.is_empty() { &[] } else { &keyed }, Some(body)).await
    }

    pub async fn server(&self) -> Value {
        let reply = self.get("/server").await;
        assert_eq!(reply.status, 200);
        reply.json().unwrap()
    }

    pub async fn negotiate(&self, accepts: &[&str]) -> Reply {
        let accepts: Vec<Value> = accepts.iter().map(|name| Value::from(*name)).collect();
        self.post("/device/capabilities", "", &json!({"accepts": accepts})).await
    }

    pub fn upgrades(&self) -> Vec<String> {
        calls_with(&self.app.calls, "device-capabilities:")
    }
}

/// `value[key]` as strings; empty when the field is absent.
pub fn names(value: &Value, key: &str) -> Vec<String> {
    let items = value.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    items.iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

pub fn has(value: &Value, key: &str, name: &str) -> bool {
    names(value, key).iter().any(|held| held == name)
}

/// `capabilities` stays within `serverCapabilities`.
fn within_offer(server: &Value) -> bool {
    names(server, "capabilities").iter().all(|held| has(server, "serverCapabilities", held))
}

pub fn phone(capabilities: &[&'static str]) -> Options {
    Options { accepts_bot: true, ..Options::with(capabilities) }
}

pub fn typed(device_type: DeviceType, capabilities: &[&'static str]) -> Options {
    Options { device_type, ..phone(capabilities) }
}

/// ts: Bot-aware server projection separates supported capabilities from device grants
#[tokio::test]
async fn bot_aware_server_projection_separates_supported_capabilities_from_device_grants() {
    let host = Host::new(&["server:read"], Bots::default()).await;
    let server = host.server().await;
    assert_eq!(names(&server, "capabilities"), ["server:read"]);
    assert!(has(&server, "serverCapabilities", "bot:read"));
    assert!(has(&server, "serverCapabilities", "bot:write"));
    assert!(!has(&server, "serverCapabilities", "tasks:read"));
    assert!(!has(&server, "serverCapabilities", "agents:read"));
    assert_ne!(names(&server, "serverCapabilities"), names(&server, "capabilities"));
}

/// ts: authenticated Bot routes enforce the frozen CRUD, access, chat, and delete contract
#[tokio::test]
async fn authenticated_bot_routes_enforce_the_frozen_crud_access_chat_and_delete_contract() {
    let host = Host::new(&["bot:read", "bot:write", "chat:read", "chat:write"], Bots::default()).await;
    assert_eq!(host.get("/bots").await.status, 200);
    // Retired surfaces are gone: archive/restore, favorites, chat capabilities and the archived list query.
    assert_eq!(host.get("/bots?includeArchived=true").await.status, 400);
    assert_eq!(host.get("/bot-capabilities").await.status, 200);
    assert_eq!(host.get("/bot-favorites").await.status, 404);
    assert_eq!(host.get("/chats/chat-1/capabilities").await.status, 404);
    let restore = [("if-match", "bot_revision_2"), ("idempotency-key", "bot-restore-key-001")];
    assert_eq!(host.send("POST", "/bots/bot-1/restore", &restore, None).await.status, 404);

    let access = json!({
        "accessMode": "full", "catalogRevision": "bot_catalog_revision_1", "confirmedForeground": true,
    });
    let body = json!({
        "name": "Planner", "purpose": "Plans", "instructions": "Plan carefully.",
        "avatar": {"version": 1, "shape": "orb", "color": "sky"}, "access": access.clone(),
    });
    assert_eq!(host.post("/bots", "bot-create-key-0001", &body).await.status, 201);
    assert_eq!(host.get("/bots/bot-1").await.status, 200);
    let rename = json!({"name": "Updated"});
    let patched = host.send("PATCH", "/bots/bot-1", &[("if-match", "bot_revision_1")], Some(&rename)).await;
    assert_eq!(patched.status, 200);
    let policy = [("if-match", "bot_policy_revision_1")];
    assert_eq!(host.send("PATCH", "/bots/bot-1/capabilities", &policy, Some(&access)).await.status, 200);
    assert_eq!(host.post("/bots/bot-1/chats", "bot-chat-key-00001", &json!({})).await.status, 201);
    assert_eq!(host.send("DELETE", "/bots/bot-1", &[("if-match", "bot_revision_2")], None).await.status, 204);

    assert_eq!(
        host.bots.log(),
        json!([
            ["list"],
            ["capabilityCatalog", DEVICE, null],
            ["create", DEVICE, "bot-create-key-0001", body],
            ["get", "bot-1", DEVICE],
            ["updateIdentity", "bot-1", "bot_revision_1", rename, DEVICE],
            ["updateAccess", DEVICE, "bot-1", "bot_policy_revision_1", access],
            ["createChat", DEVICE, "bot-1", "bot-chat-key-00001", {}],
            ["delete", "bot-1", "bot_revision_2"],
        ])
    );
}

/// ts: Bot session routes pass their request keys through to the durable session service
#[tokio::test]
async fn bot_session_routes_pass_their_request_keys_through_to_the_durable_session_service() {
    let session = sessions(&["routines", "presets", "connectionRequests"]);
    let host = Host::new(&["bot:read", "bot:write", "chat:read", "chat:write"], Bots::sessions(&session)).await;
    let key = "resume-request-0001";
    assert_eq!(host.get("/bots/bot-1/session").await.status, 200);
    assert_eq!(host.get("/bot-presets").await.status, 200);
    assert_eq!(host.post("/bots/bot-1/resume", key, &json!({})).await.status, 200);
    assert_eq!(host.post("/bots/bot-1/dismiss", key, &json!({})).await.status, 200);
    let revision = [("if-match", "routine_revision_1")];
    assert_eq!(host.send("DELETE", "/bots/bot-1/routines/routine-1", &revision, None).await.status, 204);
    let plugin = json!({"pluginId": "gmail"});
    assert_eq!(host.post("/bots/bot-1/connection-requests", "connect-request-0001", &plugin).await.status, 200);
    // A resume without a request key is refused before the session service runs.
    assert_eq!(host.post("/bots/bot-1/resume", "", &json!({})).await.status, 400);
    assert_eq!(
        session.log(),
        json!([
            ["session", "bot-1", []],
            ["presets"],
            ["resume", DEVICE, "bot-1", key, {}, false, false],
            ["dismiss", DEVICE, "bot-1", key, {}, false],
            ["deleteRoutine", "bot-1", "routine-1", "routine_revision_1"],
            ["requestConnection", DEVICE, "bot-1", "connect-request-0001", {"pluginId": "gmail"}],
        ])
    );
}

/// ts: revision 25 Bot feature tokens are announced exactly when their routes are wired
#[tokio::test]
async fn revision_25_bot_feature_tokens_are_announced_exactly_when_their_routes_are_wired() {
    let bot_tokens = |server: &Value| {
        let mut tokens = names(server, "features");
        tokens.retain(|feature| feature.starts_with("bot-"));
        tokens.sort();
        tokens
    };
    let wired = sessions(&["routines", "presets", "connectionRequests"]);
    let host = Host::new(FULL, Bots::sessions(&wired)).await;
    assert_eq!(
        bot_tokens(&host.server().await),
        ["bot-connection-requests-v1", "bot-delete-v1", "bot-durable-session-v1", "bot-presets-v1", "bot-routines-v1"]
    );

    // A host whose routine/preset/connection services are absent only offers the session.
    let host = Host::new(&["server:read", "bot:read"], Bots::sessions(&sessions(&[]))).await;
    assert_eq!(bot_tokens(&host.server().await), ["bot-delete-v1", "bot-durable-session-v1"]);

    // No durable sessions: none of the session tokens, and the routes are not found.
    let host = Host::new(&["server:read", "bot:read", "chat:read"], Bots::default()).await;
    assert_eq!(bot_tokens(&host.server().await), ["bot-delete-v1"]);
    let session = host.get("/bots/bot-1/session").await;
    assert_eq!((session.status, error_code(&session).as_str()), (404, "not_found"));
}

/// ts: Bot session routes refuse devices without the grants for transcripts and changes
#[tokio::test]
async fn bot_session_routes_refuse_devices_without_the_grants_for_transcripts_and_changes() {
    // Bot metadata only: the transcript and its stream are chat reads.
    let supports = ["routines", "presets", "connectionRequests"];
    let metadata = sessions(&supports);
    let reader = Host::new(&["bot:read"], Bots::sessions(&metadata)).await;
    for path in ["/bots/bot-1/session", "/bots/bot-1/session/events"] {
        let reply = reader.get(path).await;
        assert_eq!((reply.status, error_code(&reply).as_str()), (403, "capability_denied"), "{path}");
    }
    for (path, body) in [
        ("/bots/bot-1/resume", json!({})),
        ("/bots/bot-1/dismiss", json!({})),
        ("/bots/bot-1/stop", json!({})),
        ("/bots/bot-1/messages", json!({"text": "hi"})),
        ("/bots/bot-1/routines", json!({"name": "x", "message": "y", "schedule": {"kind": "daily", "time": "08:00"}})),
        ("/bots/bot-1/connection-requests", json!({"pluginId": "gmail"})),
        ("/bots/from-preset", json!({"presetId": "meal-planner"})),
    ] {
        assert_eq!(reader.post(path, "grant-request-00001", &body).await.status, 403, "{path}");
    }
    // Reading routines and presets is Bot metadata.
    assert_eq!(reader.get("/bots/bot-1/routines").await.status, 200);
    assert_eq!(reader.get("/bot-presets").await.status, 200);
    assert_eq!(metadata.names(), ["listRoutines", "presets"]);

    // Bot changes without chat writes may control the session but not speak in it.
    let controls = sessions(&supports);
    let writer = Host::new(&["bot:read", "bot:write", "chat:read"], Bots::sessions(&controls)).await;
    assert_eq!(writer.get("/bots/bot-1/session").await.status, 200);
    assert_eq!(writer.post("/bots/bot-1/resume", "grant-request-00002", &json!({})).await.status, 200);
    let message = writer.post("/bots/bot-1/messages", "grant-request-00003", &json!({"text": "hi"})).await;
    assert_eq!(message.status, 403);
    assert_eq!(controls.names(), ["session", "resume"]);
}

/// ts: revision 27 Bot memory and proactivity tokens are announced only while their routes are wired
#[tokio::test]
async fn revision_27_bot_memory_and_proactivity_tokens_are_announced_only_while_their_routes_are_wired() {
    for (supports, expected) in [
        (vec!["memory", "proactive"], vec!["bot-memory-v1", "bot-proactive-v1"]),
        (vec!["memory"], vec!["bot-memory-v1"]),
        (vec![], vec![]),
    ] {
        let host =
            Host::new(&["server:read", "bot:read", "bot:write", "chat:read"], Bots::sessions(&sessions(&supports)))
                .await;
        let mut tokens = names(&host.server().await, "features");
        tokens.retain(|feature| feature == "bot-memory-v1" || feature == "bot-proactive-v1");
        tokens.sort();
        assert_eq!(tokens, expected);
        // An unannounced feature's routes are not found.
        if !supports.contains(&"memory") {
            let memory = host.get("/bots/bot-1/memory").await;
            assert_eq!((memory.status, error_code(&memory).as_str()), (404, "not_found"));
        }
        if !supports.contains(&"proactive") {
            assert_eq!(host.get("/bots/bot-1/routine-suggestions").await.status, 404);
            assert_eq!(host.get("/bots/routine-notifications").await.status, 404);
        }
    }
}

/// ts: revision 27 Bot routes enforce their grants, keys and queries
#[tokio::test]
async fn revision_27_bot_routes_enforce_their_grants_keys_and_queries() {
    let proposal = "7d0c5c8e-2f0b-4c4e-9a59-3b6f1f0e9a11";
    let respond = format!("/bots/bot-1/routine-proposals/{proposal}/respond");
    let edit = json!({"edit": {"kind": "clear"}});
    let supports = ["routines", "presets", "connectionRequests", "memory", "proactive"];

    // Bot metadata alone: suggestions only. Memory and the feed quote chats.
    let metadata = sessions(&supports);
    let reader = Host::new(&["bot:read"], Bots::sessions(&metadata)).await;
    assert_eq!(reader.get("/bots/bot-1/routine-suggestions").await.status, 200);
    for path in ["/bots/bot-1/memory", "/bots/routine-notifications"] {
        let reply = reader.get(path).await;
        assert_eq!((reply.status, error_code(&reply).as_str()), (403, "capability_denied"), "{path}");
    }
    assert_eq!(reader.post("/bots/bot-1/memory/edits", "rev27-request-0001", &edit).await.status, 403);
    assert_eq!(reader.post(&respond, "rev27-request-0001", &json!({"decision": "dismiss"})).await.status, 403);
    assert_eq!(metadata.log(), json!([["routineSuggestions", "bot-1"]]));

    // Bot changes without chat reads may answer a proposal but not edit memory.
    let changes = sessions(&supports);
    let writer = Host::new(&["bot:read", "bot:write"], Bots::sessions(&changes)).await;
    assert_eq!(writer.post("/bots/bot-1/memory/edits", "rev27-request-0002", &edit).await.status, 403);
    let answered = writer.post(&respond, "rev27-request-0003", &json!({"decision": "dismiss"})).await;
    assert_eq!((answered.status, answered.json().unwrap()), (200, json!({"status": "dismissed"})));
    assert_eq!(
        changes.log(),
        json!([[
            "respondRoutineProposal", DEVICE, "bot-1", proposal, "rev27-request-0003", {"decision": "dismiss"}
        ]])
    );

    let full = sessions(&supports);
    let host = Host::new(&["bot:read", "bot:write", "chat:read"], Bots::sessions(&full)).await;
    assert_eq!(host.get("/bots/bot-1/memory").await.status, 200);
    // Edits need an Idempotency-Key; the body reaches the service as sent.
    assert_eq!(host.post("/bots/bot-1/memory/edits", "", &edit).await.status, 400);
    assert_eq!(host.post("/bots/bot-1/memory/edits", "rev27-request-0004", &edit).await.status, 200);
    assert_eq!(host.post(&respond, "", &json!({"decision": "accept"})).await.status, 400);

    let since = "2026-08-19T15:00:00.000Z";
    assert_eq!(host.get(&format!("/bots/routine-notifications?since={since}")).await.status, 200);
    assert_eq!(host.get("/bots/routine-notifications").await.status, 200);
    for query in ["limit=5".to_owned(), format!("since={since}&since={since}"), format!("since={since}&botId=bot-1")] {
        assert_eq!(host.get(&format!("/bots/routine-notifications?{query}")).await.status, 400, "{query}");
    }
    assert_eq!(host.get("/bots/bot-1/memory?x=1").await.status, 400);
    let audience = json!({"issues": false, "accessRequests": false, "messaging": false, "peers": false});
    assert_eq!(
        full.log(),
        json!([
            ["memory", "bot-1"],
            ["editMemory", DEVICE, "bot-1", "rev27-request-0004", edit],
            ["routineNotificationFeed", since, audience.clone()],
            ["routineNotificationFeed", null, audience],
        ])
    );
}

/// What each recorded `session` and `openEvents` call was asked to show.
fn views(port: &Port) -> Vec<(String, Vec<String>)> {
    port.take()
        .into_iter()
        .filter(|(name, _)| name != "registered")
        .map(|(name, args)| {
            let flags = args.as_array().unwrap().iter().find_map(Value::as_array).cloned().unwrap_or_default();
            (name, flags.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        })
        .collect()
}

fn view(name: &str, flags: &[&str]) -> (String, Vec<String>) {
    (name.to_owned(), flags.iter().map(|flag| (*flag).to_owned()).collect())
}

/// Reads a Bot's session and opens its stream.
async fn read_session(host: &Host) {
    assert_eq!(host.get("/bots/bot-1/session").await.status, 200);
    let stream = host.get("/bots/bot-1/session/events").await;
    assert_eq!(stream.status, 200);
    assert!(matches!(stream.body, ReplyBody::Sse(_)));
}

/// ts: a device opts into Bot session cards with bot:cards, and only then is served them
#[tokio::test]
async fn a_device_opts_into_bot_session_cards_with_bot_cards_and_only_then_is_served_them() {
    let seen = sessions(&["routines", "presets", "connectionRequests", "memory", "proactive"]);
    let plain = Host::new(&["server:read", "bot:read", "chat:read"], Bots::sessions(&seen)).await;
    let accepted = plain.negotiate(&["bot:cards"]).await;
    assert_eq!(accepted.status, 200);
    assert!(has(&accepted.json().unwrap(), "capabilities", "bot:cards"));
    // `/server` offers the grant, so a client can confirm and persist it.
    assert!(has(&plain.server().await, "serverCapabilities", "bot:cards"));
    read_session(&plain).await;
    let carded = Host::with(
        typed(DeviceType::Mac, &["server:read", "bot:read", "chat:read", "bot:cards"]),
        Bots::sessions(&seen),
    )
    .await;
    read_session(&carded).await;
    assert_eq!(
        views(&seen),
        [view("session", &[]), view("openEvents", &[]), view("session", &["cards"]), view("openEvents", &["cards"])]
    );

    // A host without Bot sessions has no cards to offer.
    let unwired = Host::new(&["server:read", "bot:read"], Bots::default()).await;
    assert_eq!(unwired.negotiate(&["bot:cards"]).await.status, 404);
    assert!(!has(&unwired.server().await, "serverCapabilities", "bot:cards"));
}

/// ts: a Bot opt-in the host does not advertise is neither granted nor projected, so capabilities stay within serverCapabilities
#[tokio::test]
async fn a_bot_opt_in_the_host_does_not_advertise_is_neither_granted_nor_projected() {
    // Chat progress is served, but no watch, open-work, routine-model or peer routes are wired.
    let served = |options: Options| Options { v3: true, ..options };
    let reads = ["server:read", "bot:read", "chat:read"];
    let host = Host::with(served(typed(DeviceType::Mac, &reads)), Bots::default()).await;
    for capability in ["bot:watches", "bot:open-work", "bot:routine-models", "bot:peers"] {
        assert_eq!(host.negotiate(&[capability]).await.status, 404, "{capability}");
    }
    assert!(host.upgrades().is_empty(), "nothing was granted");
    // A grant held from earlier is left out of `/server` where it is not advertised.
    let held = ["server:read", "bot:read", "chat:read", "bot:watches"];
    let server = Host::with(served(typed(DeviceType::Mac, &held)), Bots::default()).await.server().await;
    assert!(!has(&server, "capabilities", "bot:watches"));
    assert!(within_offer(&server), "{server:?}");
    // A device paired without Bot capabilities is offered no Bot opt-in, even where Bot sessions are served.
    let options = Options { accepts_progress: true, ..Options::with(&["server:read", "tasks:read"]) };
    let plain = Host::with(served(options), Bots::sessions(&sessions(&["memory", "proactive"]))).await;
    assert_eq!(plain.negotiate(&["bot:cards"]).await.status, 404);
    let server = plain.server().await;
    assert!(within_offer(&server), "{server:?}");
}

/// ts: a negotiated grant the host stopped serving drops out of /server and returns once served again
#[tokio::test]
async fn a_negotiated_grant_the_host_stopped_serving_drops_out_of_server_and_returns_once_served_again() {
    // A desktop that negotiated background jobs and simulator control while the host served both.
    let held = ["server:read", "chat:read", "chat:write", "tasks:read", "chat:jobs", "simulators:control"];
    let options = |background_jobs| Options {
        accepts_progress: true,
        accepts_bot: false,
        v3: true,
        background_jobs,
        ..typed(DeviceType::Mac, &held)
    };
    // The host has since turned off background jobs and has no simulators.
    let off = Host::with(options(false), Bots::default()).await;
    let server = off.server().await;
    assert!(within_offer(&server), "{server:?}");
    // Base grants are always offered, so they stay.
    assert_eq!(names(&server, "capabilities"), ["server:read", "chat:read", "chat:write", "tasks:read"]);
    // Reading `/server` rewrites no grant.
    assert!(off.upgrades().is_empty());
    // With jobs served again, the same stored grant is projected again.
    let server = Host::with(options(true), Bots::default()).await.server().await;
    assert!(within_offer(&server), "{server:?}");
    assert!(has(&server, "capabilities", "chat:jobs"));
}

/// ts: Bot capability catalogs strictly route optional authenticated Bot targets
#[tokio::test]
async fn bot_capability_catalogs_strictly_route_optional_authenticated_bot_targets() {
    let host = Host::new(&["bot:read"], Bots::default()).await;
    let generic = host.get("/bot-capabilities").await;
    assert_eq!(generic.status, 200);
    let generic = generic.json().unwrap();
    assert_eq!((generic.get("skillsEnabled"), generic.get("skills")), (Some(&json!(false)), Some(&json!([]))));
    for bot in ["bot-1", "bot-2"] {
        let target = host.get(&format!("/bot-capabilities?botId={bot}")).await;
        assert_eq!(target.status, 200);
        let saved = json!([{"id": format!("skill_saved_{bot}"), "label": "Saved skill", "available": false}]);
        assert_eq!(target.json().unwrap().get("skills"), Some(&saved));
    }
    for query in [
        "botId=bot-1&botId=bot-2".to_owned(),
        "target=bot-1".to_owned(),
        "botId=".to_owned(),
        format!("botId={}", "b".repeat(161)),
        "botId=bot/id".to_owned(),
        "botId=bot-1&".to_owned(),
    ] {
        let reply = host.get(&format!("/bot-capabilities?{query}")).await;
        assert_eq!((reply.status, error_code(&reply).as_str()), (400, "invalid_request"), "{query}");
    }
    let missing = host.get("/bot-capabilities?botId=bot-missing").await;
    assert_eq!((missing.status, error_code(&missing).as_str()), (404, "not_found"));
    assert_eq!(
        host.bots.log(),
        json!([
            ["capabilityCatalog", DEVICE, null],
            ["capabilityCatalog", DEVICE, "bot-1"],
            ["capabilityCatalog", DEVICE, "bot-2"],
            ["capabilityCatalog", DEVICE, "bot-missing"],
        ])
    );
}

/// ts: Bot inbox and avatar routes preserve device grants, approval ownership, and binary headers
#[tokio::test]
async fn bot_inbox_and_avatar_routes_preserve_device_grants_approval_ownership_and_binary_headers() {
    let host = Host::new(&["bot:read", "bot:write", "chat:read"], Bots::default()).await;
    let inbox = host.get("/bot-conversations?query=plan+week&limit=10").await;
    assert_eq!(inbox.status, 200);
    let listed = inbox.json().unwrap();
    let row = listed.get("conversations").and_then(|rows| rows.get_index(0)).unwrap();
    assert_eq!(row.get("canRespondToApproval"), Some(&json!(true)));
    assert_eq!(host.bots.log(), json!([["listConversations", DEVICE, {"query": "plan week", "limit": 10}]]));

    // A search reaches the Bot service as typed, whichever way the client encoded it.
    for (encoded, typed) in
        [("plan%20week", "plan week"), ("caf%C3%A9%20%26%20bar", "café & bar"), ("100%25+done%2B", "100% done+")]
    {
        assert_eq!(host.get(&format!("/bot-conversations?query={encoded}")).await.status, 200, "{encoded}");
        assert_eq!(host.bots.log(), json!([["listConversations", DEVICE, {"query": typed}]]), "{encoded}");
    }
    // Only query values are decoded: an encoded path, a broken escape, an escape that isn't UTF-8
    // or one that decodes to a control is refused.
    for target in [
        "/bot%2Dconversations",
        "/bot-conversations?query=plan%2",
        "/bot-conversations?query=%FF",
        "/bot-conversations?query=a%00b",
        "/bot-conversations?query=a%0Ab",
    ] {
        let refused = host.get(target).await;
        assert_eq!((refused.status, error_code(&refused).as_str()), (400, "invalid_request"), "{target}");
    }

    let photo = json!({"mimeType": "image/png", "data": "aVZCTw=="});
    let put = [("if-match", "bot_revision_1"), ("idempotency-key", "bot-avatar-put-key-0001")];
    let uploaded = host.send("PUT", "/bots/bot-1/avatar", &put, Some(&photo)).await;
    assert_eq!(uploaded.status, 200);
    let metadata = uploaded.json().unwrap();
    assert_eq!(metadata.get("mimeType"), Some(&json!("image/png")));
    let asset = metadata.get("assetRevision").and_then(Value::as_str).unwrap();

    let content = host.get(&format!("/bots/bot-1/avatar/{asset}")).await;
    assert_eq!(content.status, 200);
    assert_eq!(content.header("content-type"), Some("image/png"));
    assert_eq!(content.header("cache-control"), Some("no-store"));
    assert_eq!(content.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(content.body_bytes(), b"pngdata");
    assert_eq!(host.send("DELETE", "/bots/bot-1/avatar", &[("if-match", asset)], None).await.status, 200);
    assert_eq!(
        host.bots.log(),
        json!([
            ["putAvatar", DEVICE, "bot-1", "bot_revision_1", "bot-avatar-put-key-0001", photo],
            ["avatarContent", "bot-1", asset],
            ["deleteAvatar", "bot-1", asset],
        ])
    );

    let denied = Host::new(&["bot:read"], Bots::default()).await;
    let reply = denied.get("/bot-conversations").await;
    assert_eq!((reply.status, error_code(&reply).as_str()), (403, "capability_denied"));
    assert!(denied.bots.names().is_empty());
}

/// ts: Bot mutations require every declared device grant before body effects
#[tokio::test]
async fn bot_mutations_require_every_declared_device_grant_before_body_effects() {
    let host = Host::new(&["bot:write", "chat:write"], Bots::default()).await;
    let reply = host.post("/bots", "bot-create-key-0002", &json!({"unexpected": true})).await;
    assert_eq!((reply.status, error_code(&reply).as_str()), (403, "capability_denied"));
    assert!(host.bots.names().is_empty());
}

/// A body whose last bytes arrive after `before_end` ran.
struct StalledBody<F: Fn() + Send + Sync>(F);

impl<F: Fn() + Send + Sync> BodySource for StalledBody<F> {
    fn read(&mut self, _limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>> {
        Box::pin(async move {
            let mut bytes = b"{".to_vec();
            tokio::task::yield_now().await;
            (self.0)();
            bytes.extend_from_slice(b"}");
            Ok(bytes)
        })
    }
}

/// ts: a stalled Bot mutation body is parsed before revocation admission
#[tokio::test]
async fn a_stalled_bot_mutation_body_is_parsed_before_revocation_admission() {
    let host = Host::new(&["bot:read", "bot:write"], Bots::default()).await;
    let devices = host.app.devices.clone();
    let mut request = App::authed("POST", "/bots")
        .header("content-type", "application/json")
        .header("idempotency-key", "bot-stalled-revocation-001");
    request.body = Box::new(StalledBody(move || devices.blocked.store(true, Ordering::SeqCst)));
    let reply = host.app.send(request).await;
    assert_eq!((reply.status, error_code(&reply).as_str()), (403, "credential_revoked"));
    assert!(host.bots.names().is_empty());
}

/// ts: the Bot question answer route passes its waitId, request key and answer through
#[tokio::test]
async fn the_bot_question_answer_route_passes_its_wait_id_request_key_and_answer_through() {
    let session = sessions(&["routines", "presets", "connectionRequests"]);
    let host = Host::new(&["bot:read", "bot:write"], Bots::sessions(&session)).await;
    let wait = "5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c";
    let path = format!("/bots/bot-1/questions/{wait}/answer");
    let answer = json!({"cancelled": false, "answers": [{"questionIndex": 0, "kind": "option", "answer": "Blue"}]});
    let reply = host.post(&path, "answer-request-0001", &answer).await;
    assert_eq!((reply.status, reply.json().unwrap()), (200, json!({"waitId": wait})));
    assert_eq!(
        session.log(),
        json!([["answerQuestion", DEVICE, "bot-1", wait, "answer-request-0001", answer.clone(), false]])
    );
    // Without an Idempotency-Key the answer is refused before the session service runs.
    assert_eq!(host.post(&path, "", &answer).await.status, 400);
    assert!(session.names().is_empty());
}

/// ts: the approval route answers a durable Bot's approval by waitId, and only for a device that may use Bots
#[tokio::test]
async fn the_approval_route_answers_a_durable_bots_approval_by_wait_id() {
    let wait = "8d1e2f3a-4b5c-4d6e-9f70-a1b2c3d4e5f6";
    let session = sessions(&["routines", "presets", "connectionRequests"]);
    let allow = json!({"decision": "allow"});
    let host = Host::new(&["approval:respond", "bot:read", "bot:write"], Bots::sessions(&session)).await;
    let reply = host.post(&format!("/approvals/{wait}/respond"), "approve-request-0001", &allow).await;
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.json().unwrap(),
        json!({"approvalId": wait, "decision": "allow", "resolvedAt": "2026-10-08T00:00:00.000Z"})
    );
    assert_eq!(session.log(), json!([["respondApproval", DEVICE, wait, "allow", "approve-request-0001", null, false]]));
    // Any other id is still a workspace chat approval, never a Bot's.
    host.post("/approvals/approval-other/respond", "approve-request-0002", &allow).await;
    assert!(session.names().is_empty());

    let no_bots = Host::new(&["approval:respond", "bot:read"], Bots::sessions(&session)).await;
    let reply = no_bots.post(&format!("/approvals/{wait}/respond"), "approve-request-0003", &allow).await;
    assert_eq!(reply.status, 403);
    assert!(session.names().is_empty(), "a device without Bot write access never reaches the Bot");
}

/// ts: the Bot question answer route needs Bot write access
#[tokio::test]
async fn the_bot_question_answer_route_needs_bot_write_access() {
    let session = sessions(&["routines", "presets", "connectionRequests"]);
    let host = Host::new(&["bot:read"], Bots::sessions(&session)).await;
    let path = "/bots/bot-1/questions/5f0c1a2e-7b3d-4e9a-8c61-0d2e3f4a5b6c/answer";
    let reply = host.post(path, "answer-request-0009", &json!({"cancelled": true, "answers": []})).await;
    assert_eq!(reply.status, 403);
    assert!(session.names().is_empty(), "a read-only device never reaches the Bot");
}

/// ts: bot-activity-v1 and bot:activity are offered only while activity frames and chatActivity are both wired
#[tokio::test]
async fn bot_activity_v1_and_bot_activity_are_offered_only_while_activity_frames_and_chat_activity_are_both_wired() {
    for (frames, chat_activity, wired) in [(true, true, true), (true, false, false), (false, true, false)] {
        let label = format!("{frames}/{chat_activity}");
        let seen = sessions(if frames { &["activity"] } else { &[] });
        let bots = || Bots { registry: Registry { chat_activity, ..Registry::default() }, ..Bots::sessions(&seen) };
        let host = Host::new(&["server:read", "bot:read", "chat:read"], bots()).await;
        let server = host.server().await;
        assert_eq!(has(&server, "features", "bot-activity-v1"), wired, "{label}");
        assert_eq!(has(&server, "serverCapabilities", "bot:activity"), wired, "{label}");
        let reply = host.negotiate(&["bot:activity"]).await;
        assert_eq!(reply.status, if wired { 200 } else { 404 }, "{label}");
        if !wired {
            assert_eq!(error_code(&reply), "not_found", "never the misleading credential_revoked");
        }

        // A phone that already holds the grant (paired while this Mac was fully wired) is served
        // activity on its session and stream only while both halves are wired now.
        let holder = Host::new(&["server:read", "bot:read", "chat:read", "bot:activity"], bots()).await;
        read_session(&holder).await;
        let shown: &[&str] = if wired { &["activity"] } else { &[] };
        assert_eq!(views(&seen), [view("session", shown), view("openEvents", shown)], "{label}");
    }
}

/// ts: bot-attachments-v1 is offered only while Bot uploads are wired, and its routes reach the Bot session
#[tokio::test]
async fn bot_attachments_v1_is_offered_only_while_bot_uploads_are_wired_and_its_routes_reach_the_bot_session() {
    let attachment = format!("att_{}", "A".repeat(43));
    let body = json!({"name": "a.txt", "mimeType": "text/plain", "kind": "text", "text": "hi"});
    for wired in [true, false] {
        let session = sessions(if wired { &["attachments"] } else { &[] });
        let host = Host::new(FULL, Bots::sessions(&session)).await;
        assert_eq!(has(&host.server().await, "features", "bot-attachments-v1"), wired);
        let upload = host.post("/bots/bot-1/attachments", "", &body).await;
        assert_eq!(upload.status, if wired { 201 } else { 404 });
        if wired {
            assert_eq!(upload.json().unwrap().get("id"), Some(&json!(attachment.as_str())));
        }
        let removed = host.send("DELETE", &format!("/bots/bot-1/attachments/{attachment}"), &[], None).await;
        assert_eq!(removed.status, if wired { 204 } else { 404 });
        let expected = json!([
            ["uploadAttachment", DEVICE, "bot-1", body.clone()],
            ["removeAttachment", DEVICE, "bot-1", attachment.as_str()],
        ]);
        assert_eq!(session.log(), if wired { expected } else { json!([]) });
    }
}

/// ts: attachments:raw is offered with uploads, and a holder uploads a picture as raw bytes to chats and Bots
#[tokio::test]
async fn attachments_raw_is_offered_with_uploads_and_a_holder_uploads_a_picture_as_raw_bytes_to_chats_and_bots() {
    // A real 1x1 PNG, so the store's own checks decide what is accepted.
    let png = crate::raw_chat_uploads::png();
    let store = AttachmentStore::new(AttachmentStoreOptions::default());
    let staged: Arc<Mutex<Vec<(String, f64)>>> = Arc::default();
    let recorded = staged.clone();
    let session = Port::new(&["attachments"], move |name, args| {
        if name != "uploadAttachment" {
            return Ok(json!({}));
        }
        let text = |index: usize| args.get_index(index).and_then(Value::as_str).unwrap().to_owned();
        let projection = store.upload(&text(0), &format!("bot:{}", text(1)), args.get_index(2).unwrap())?;
        recorded.lock().unwrap().push((
            projection.get("name").and_then(Value::as_str).unwrap().to_owned(),
            projection.get("size").and_then(Value::as_f64).unwrap(),
        ));
        Ok(projection)
    });
    let raw = |path: &str, body: &[u8], content_type: &str, name: Option<&str>| {
        let request = App::authed("POST", path)
            .header("content-type", content_type)
            .header("content-length", &body.len().to_string());
        match name {
            Some(name) => request.header("aiden-attachment-name", name),
            None => request,
        }
        .raw_body(body.to_vec())
    };
    let cafe = Some("Caf%C3%A9%20photo.png");
    let bot_path = "/bots/bot-1/attachments";
    let chat_path = "/chats/chat-1/attachments";
    // The chat's own store, so the case can see that a refused picture never reached it.
    let chat_uploads = AttachmentStore::new(AttachmentStoreOptions::default());
    let wire = |mut options: Options, uploads: &AttachmentStore| {
        let uploads = uploads.clone();
        options.wire_chats = Some(Box::new(move |chats| chats.with_attachments(uploads)));
        options
    };

    let before = Host::with(wire(phone(FULL), &chat_uploads), Bots::sessions(&session)).await;
    let server = before.server().await;
    assert!(has(&server, "serverCapabilities", "attachments:raw"));
    assert!(!names(&server, "features").iter().any(|f| f.contains("raw")), "no feature token is spent on it");
    let refused = before.app.send(raw(bot_path, &png, "image/png", cafe)).await;
    assert_eq!(refused.status, 403, "raw bytes need the opt-in");
    // The refusal every client reads from the shared revision 50 fixture.
    let contract = fixture_file("contract.json");
    let expected = contract.get("rawUploads").and_then(|raw| raw.get("withoutGrant")).unwrap().get("error").unwrap();
    let refusal = refused.json().unwrap();
    let refusal = refusal.get("error").unwrap();
    for field in ["code", "message", "retryable"] {
        assert!(refusal.get(field).is_some());
        assert_eq!(refusal.get(field), expected.get(field), "{field}");
    }
    assert_eq!(before.app.send(raw(chat_path, &png, "image/png", cafe)).await.status, 403);
    assert_eq!(before.negotiate(&["attachments:raw"]).await.status, 200);
    assert!(session.names().is_empty());

    let mut grants = FULL.to_vec();
    grants.push("attachments:raw");
    let holder = Host::with(wire(typed(DeviceType::Android, &grants), &chat_uploads), Bots::sessions(&session)).await;
    let accepted = holder.app.send(raw(bot_path, &png, "image/png", cafe)).await;
    assert_eq!(accepted.status, 201);
    let reference = accepted.json().unwrap();
    assert_eq!(reference.get("name"), Some(&json!("Café photo.png")));
    assert_eq!(reference.get("mimeType"), Some(&json!("image/png")));
    assert_eq!(reference.get("kind"), Some(&json!("image")));
    assert_eq!(reference.get("size"), Some(&json!(png.len())), "the reference counts the picture's own bytes");
    assert!(is_attachment_id(reference.get("id").and_then(Value::as_str).unwrap()));

    let chat = holder.app.send(raw(chat_path, &png, "image/png", cafe)).await;
    assert_eq!(chat.status, 201);
    let chat_attachment = chat.json().unwrap();
    let chat_attachment = chat_attachment.get("id").and_then(Value::as_str).unwrap();
    chat_uploads.remove(DEVICE, "chat-1", chat_attachment).expect("the chat's own store holds the picture");

    // The same store checks apply: bytes that are not the declared picture, no name, too large.
    assert_eq!(holder.app.send(raw(bot_path, b"not a picture", "image/png", cafe)).await.status, 400);
    assert_eq!(holder.app.send(raw(bot_path, &png, "image/png", None)).await.status, 400);
    let oversized = vec![0; 8 * 1024 * 1024 + 1];
    assert_eq!(holder.app.send(raw(bot_path, &oversized, "image/png", cafe)).await.status, 413);
    let other = holder.app.send(raw(bot_path, &png, "image/gif", cafe)).await;
    assert_eq!(other.status, 415, "anything else is still read as the JSON upload");
    assert_eq!(*staged.lock().unwrap(), [("Café photo.png".to_owned(), png.len() as f64)]);
}

/// Every route that returns a Bot detail, keyed by name.
async fn bot_details(host: &Host) -> Vec<(&'static str, Value)> {
    let revision = ("if-match", "bot_revision_1");
    let full = json!({"name": "Planner", "purpose": "", "instructions": "Help me plan."});
    let rename = json!({"name": "Planner"});
    let mut shown = Vec::new();
    for (name, reply) in [
        ("get", host.get("/bots/bot-1").await),
        ("create", host.post("/bots", "bot-create-key-0000001", &full).await),
        ("patch", host.send("PATCH", "/bots/bot-1", &[revision], Some(&rename)).await),
        ("avatar delete", host.send("DELETE", "/bots/bot-1/avatar", &[revision], None).await),
    ] {
        assert!(matches!(reply.status, 200 | 201), "{name}: {}", reply.status);
        shown.push((name, reply.json().unwrap()));
    }
    shown
}

/// ts: only a device holding bot:activity is served activity frames and a Bot's chatActivity
#[tokio::test]
async fn only_a_device_holding_bot_activity_is_served_activity_frames_and_a_bots_chat_activity() {
    let seen = sessions(&["activity"]);
    for (held, flags) in [(false, &[][..]), (true, &["activity"][..])] {
        let mut grants = vec!["server:read", "bot:read", "bot:write", "chat:read"];
        if held {
            grants.push("bot:activity");
        }
        let registry = Registry { chat_activity: true, ..Registry::default() };
        let host = Host::new(&grants, Bots { registry, ..Bots::sessions(&seen) }).await;
        read_session(&host).await;
        for (route, detail) in bot_details(&host).await {
            assert_eq!(detail.get("chatActivity").is_some(), held, "{route}");
        }
        assert_eq!(views(&seen), [view("session", flags), view("openEvents", flags)]);
    }
}

/// ts: bot:handoffs and bot:handoff-notes are offered and negotiable only while the hand-off and pause routes are wired, with no new feature token
#[tokio::test]
async fn bot_handoffs_and_bot_handoff_notes_are_offered_and_negotiable_only_while_wired() {
    let capabilities = ["bot:handoffs", "bot:handoff-notes"];
    let mut features = Vec::new();
    for wired in [true, false] {
        let session = sessions(if wired { &["handoffs"] } else { &[] });
        let host = Host::new(CONTROLS, Bots::sessions(&session)).await;
        let server = host.server().await;
        for capability in capabilities {
            assert_eq!(has(&server, "serverCapabilities", capability), wired, "{capability}");
            assert!(!has(&server, "capabilities", capability), "{capability} offered, not yet granted");
        }
        features.push(names(&server, "features"));
        let reply = host.negotiate(&capabilities).await;
        assert_eq!(reply.status, if wired { 200 } else { 404 });
        if wired {
            let granted = reply.json().unwrap();
            assert!(capabilities.iter().all(|capability| has(&granted, "capabilities", capability)));
        } else {
            assert_eq!(error_code(&reply), "not_found");
        }
    }
    // The `/server` feature budget is full: the capability alone announces revision 37.
    assert_eq!(features[0], features[1]);

    // A device that never accepted the Bot vocabulary is not told about it.
    let legacy = Options::with(&["server:read", "bot:read"]);
    let server = Host::with(legacy, Bots::sessions(&sessions(&["handoffs"]))).await.server().await;
    assert!(capabilities.iter().all(|capability| !has(&server, "serverCapabilities", capability)));
}

/// ts: the hand-off and pause routes need bot:write and bot:handoffs, an Idempotency-Key, and a wired host
#[tokio::test]
async fn the_hand_off_and_pause_routes_need_bot_write_and_bot_handoffs_an_idempotency_key_and_a_wired_host() {
    async fn call(host: &Host, path: &str, method: &str, key: &str, body: Option<&Value>) -> Reply {
        let keyed = [("idempotency-key", key)];
        host.send(method, path, if key.is_empty() { &[] } else { &keyed }, body).await
    }
    let answer = format!("/bots/bot-1/handoffs/{HANDOFF_WAIT}/answer");
    let open = format!("/bots/bot-1/handoffs/{HANDOFF_WAIT}/open-on-mac");
    let done = json!({"outcome": "done", "note": "Entered it."});
    let empty = json!({});
    let routes: [(&str, &str, Option<&Value>); 4] = [
        (&answer, "POST", Some(&done)),
        (&open, "POST", Some(&empty)),
        ("/bots/bot-1/pause", "POST", Some(&empty)),
        ("/bots/bot-1/pause", "DELETE", None),
    ];

    let seen = sessions(&["handoffs"]);
    let holder = Host::new(&["server:read", "bot:read", "bot:write", "bot:handoffs"], Bots::sessions(&seen)).await;
    let answered = call(&holder, &answer, "POST", "handoff-request-0001", Some(&done)).await;
    assert_eq!((answered.status, answered.json().unwrap()), (200, json!({"waitId": HANDOFF_WAIT})));
    let opened = call(&holder, &open, "POST", "open-request-000001", Some(&empty)).await;
    assert_eq!(opened.json().unwrap(), json!({"waitId": HANDOFF_WAIT, "opened": true}));
    let paused = call(&holder, "/bots/bot-1/pause", "POST", "pause-request-000001", Some(&empty)).await;
    assert_eq!(paused.json().unwrap(), json!({"state": "paused", "interrupted": false}));
    let unpaused = call(&holder, "/bots/bot-1/pause", "DELETE", "unpause-request-0001", None).await;
    assert_eq!(unpaused.json().unwrap(), json!({"state": "idle", "interrupted": false}));
    assert_eq!(
        seen.log(),
        json!([
            ["answerHandoff", DEVICE, "bot-1", HANDOFF_WAIT, "handoff-request-0001", done.clone()],
            ["openHandoffOnMac", DEVICE, "bot-1", HANDOFF_WAIT, "open-request-000001", {}],
            ["pause", DEVICE, "bot-1", "pause-request-000001", {}],
            ["unpause", DEVICE, "bot-1", "unpause-request-0001"],
        ])
    );

    // Refused before the session service runs: no key, a query, a malformed wait id.
    for (path, method, body) in routes {
        assert_eq!(call(&holder, path, method, "", body).await.status, 400, "{method} {path} without a key");
        let queried = call(&holder, &format!("{path}?x=1"), method, "query-request-00001", body).await;
        assert_eq!(queried.status, 400, "{method} {path}?x=1");
    }
    let malformed = json!({"outcome": "done"});
    let path = "/bots/bot-1/handoffs/not_a_wait!/answer";
    assert_eq!(call(&holder, path, "POST", "handoff-request-0002", Some(&malformed)).await.status, 404);
    assert!(seen.names().is_empty());

    for (label, capabilities, wired, status) in [
        ("without bot:handoffs", vec!["server:read", "bot:read", "bot:write"], true, 403),
        ("without bot:write", vec!["server:read", "bot:read", "bot:handoffs"], true, 403),
        ("on an unwired host", vec!["server:read", "bot:read", "bot:write", "bot:handoffs"], false, 404),
    ] {
        let seen = sessions(if wired { &["handoffs"] } else { &[] });
        let host = Host::new(&capabilities, Bots::sessions(&seen)).await;
        for (path, method, body) in routes {
            let reply = call(&host, path, method, "refused-request-0001", body).await;
            assert_eq!(reply.status, status, "{label}: {method} {path}");
            assert_eq!(error_code(&reply), if status == 403 { "capability_denied" } else { "not_found" });
        }
        assert!(seen.names().is_empty(), "{label}");
    }
}

/// ts: a paused Bot reads paused only to a device holding bot:handoffs, on every route that returns a Bot and on its session
#[tokio::test]
async fn a_paused_bot_reads_paused_only_to_a_device_holding_bot_handoffs_on_every_route_and_its_session() {
    for (label, held, wired) in [("plain", false, true), ("holder", true, true), ("unwired host", true, false)] {
        let mut grants = FULL.to_vec();
        if held {
            grants.push("bot:handoffs");
        }
        let shown = held && wired;
        let seen = sessions(if wired { &["presets", "handoffs"] } else { &["presets"] });
        let registry = Registry { paused: true, ..Registry::default() };
        let host = Host::new(&grants, Bots { registry, ..Bots::sessions(&seen) }).await;

        let list = host.get("/bots").await.json().unwrap();
        let mut bots = vec![("list", list.get("bots").and_then(|bots| bots.get_index(0)).cloned().unwrap())];
        bots.extend(bot_details(&host).await);
        // A preset tap that lands on the existing (paused) Bot.
        let preset = host.post("/bots/from-preset", "preset-create-key-00036", &json!({"presetId": "planner"})).await;
        assert!(matches!(preset.status, 200 | 201), "{label}: {}", preset.status);
        bots.push(("from preset", preset.json().unwrap().get("bot").cloned().unwrap()));
        for (route, bot) in bots {
            let state = bot.get("sessionState").and_then(Value::as_str);
            assert_eq!(state, Some(if shown { "paused" } else { "unavailable" }), "{label} {route}");
            assert_eq!(bot.get("paused"), shown.then(|| json!(true)).as_ref(), "{label} {route}");
        }
        seen.take();

        read_session(&host).await;
        // Every other write that can meet a paused Bot names the pause in the device's own words.
        for (path, key, body) in [
            ("/bots/bot-1/messages".to_owned(), "message-key-000000036", json!({"text": "hi"})),
            ("/bots/bot-1/stop".to_owned(), "stop-key-00000000036", json!({})),
            ("/bots/bot-1/resume".to_owned(), "resume-key-000000036", json!({})),
            ("/bots/bot-1/dismiss".to_owned(), "dismiss-key-00000036", json!({})),
            (format!("/bots/bot-1/questions/{HANDOFF_WAIT}/answer"), "question-key-0000036", json!({"answers": []})),
        ] {
            assert!(matches!(host.post(&path, key, &body).await.status, 200 | 202), "{label} {path}");
        }
        let flags = if shown { json!(["handoffs"]) } else { json!([]) };
        let calls = seen.log();
        assert_eq!(
            calls,
            json!([
                ["session", "bot-1", flags.clone()],
                ["openEvents", DEVICE, "bot-1", flags],
                ["registered"],
                ["send", DEVICE, "bot-1", "message-key-000000036", {"text": "hi"}, shown],
                ["stop", DEVICE, "bot-1", "stop-key-00000000036", {}, shown],
                ["resume", DEVICE, "bot-1", "resume-key-000000036", {}, shown, false],
                ["dismiss", DEVICE, "bot-1", "dismiss-key-00000036", {}, shown],
                ["answerQuestion", DEVICE, "bot-1", HANDOFF_WAIT, "question-key-0000036", {"answers": []}, shown],
            ]),
            "{label}"
        );
    }
}

/// `hostFeed.open`, recording what each device may be shown.
#[derive(Default)]
struct RecordingFeed(Mutex<Vec<bool>>);

impl HostFeedPort for RecordingFeed {
    fn open(&self, _device_id: &str, bot_handoffs: bool, _cursor: Option<&str>) -> HostResult<Vec<(u64, Value)>> {
        self.0.lock().unwrap().push(bot_handoffs);
        Ok(Vec::new())
    }
}

/// ts: a paired desktop's host feed carries paused Bot rows only when it holds bot:handoffs on a host that serves them
#[tokio::test]
async fn a_paired_desktops_host_feed_carries_paused_bot_rows_only_when_it_holds_bot_handoffs_on_a_serving_host() {
    for (held, wired, expected) in [(true, true, true), (false, true, false), (true, false, false)] {
        let mut grants =
            vec!["server:read", "chat:read", "chat:write", "host:events", "runs:observe", "runs:control", "bot:read"];
        if held {
            grants.push("bot:handoffs");
        }
        let feed = Arc::new(RecordingFeed::default());
        let port: Arc<dyn HostFeedPort> = feed.clone();
        let options = Options { accepts_progress: true, ..typed(DeviceType::Mac, &grants) };
        let bots = Bots {
            more: Some(Box::new(move |extensions| extensions.host_feed = Some(port))),
            ..Bots::sessions(&sessions(if wired { &["handoffs"] } else { &[] }))
        };
        let mac = Host::with(options, bots).await;
        assert_eq!(mac.get("/host/events").await.status, 200);
        assert_eq!(*feed.0.lock().unwrap(), [expected], "held {held}, wired {wired}");
    }
}

/// ts: bot:images is offered and negotiable while shared images are served, and only a holder reads an image's bytes
#[tokio::test]
async fn bot_images_is_offered_and_negotiable_while_shared_images_are_served_and_only_a_holder_reads_bytes() {
    let reads = ["server:read", "bot:read", "chat:read"];
    let image = "/bots/bot_1/session/images/entry_2";
    for wired in [true, false] {
        let session = sessions(if wired { &["images"] } else { &[] });
        let host = Host::with(typed(DeviceType::Android, &reads), Bots::sessions(&session)).await;
        let server = host.server().await;
        assert_eq!(has(&server, "serverCapabilities", "bot:images"), wired);
        assert!(!has(&server, "capabilities", "bot:images"), "offered, not yet granted");
        assert_eq!(host.negotiate(&["bot:images"]).await.status, if wired { 200 } else { 404 });
        // Unwired hosts have no route; a wired host refuses a device that does not hold the opt-in.
        assert_eq!(host.get(image).await.status, if wired { 403 } else { 404 });
    }

    let seen = sessions(&["images"]);
    let holder = Host::new(&["server:read", "bot:read", "chat:read", "bot:images"], Bots::sessions(&seen)).await;
    let plain = Host::new(&reads, Bots::sessions(&seen)).await;
    let reply = holder.get(image).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("image/png"));
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    use base64::Engine as _;
    assert_eq!(reply.body_bytes(), base64::engine::general_purpose::STANDARD.decode(PNG_64).unwrap());
    let gone = holder.get("/bots/bot_1/session/images/entry_9").await;
    assert_eq!((gone.status, error_code(&gone).as_str()), (404, "not_found"));
    let refused = plain.get(image).await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    seen.take();
    holder.get("/bots/bot_1/session").await;
    plain.get("/bots/bot_1/session").await;
    assert_eq!(views(&seen), [view("session", &["images"]), view("session", &[])]);
}

/// ts: bot:issues is offered and negotiable only while the issue route is wired, with no new feature token
#[tokio::test]
async fn bot_issues_is_offered_and_negotiable_only_while_the_issue_route_is_wired_with_no_new_feature_token() {
    let mut features = Vec::new();
    for wired in [true, false] {
        let session = sessions(if wired { &["handoffs", "issues"] } else { &["handoffs"] });
        let host = Host::new(CONTROLS, Bots::sessions(&session)).await;
        let server = host.server().await;
        assert_eq!(has(&server, "serverCapabilities", "bot:issues"), wired);
        assert!(!has(&server, "capabilities", "bot:issues"), "offered, not yet granted");
        features.push(names(&server, "features"));
        let reply = host.negotiate(&["bot:issues"]).await;
        assert_eq!(reply.status, if wired { 200 } else { 404 });
        if wired {
            assert!(has(&reply.json().unwrap(), "capabilities", "bot:issues"));
        } else {
            assert_eq!(error_code(&reply), "not_found");
        }
    }
    // The `/server` feature budget is unchanged: the capability alone announces revision 42.
    assert_eq!(features[0], features[1]);

    // A device that never accepted the Bot vocabulary is not told about it.
    let legacy = Options::with(&["server:read", "bot:read"]);
    let server = Host::with(legacy, Bots::sessions(&sessions(&["handoffs", "issues"]))).await.server().await;
    assert_eq!(server.get("serverCapabilities"), None);
}

/// ts: issue cards reach only a device holding bot:issues, and only its summaries carry issueCount
#[tokio::test]
async fn issue_cards_reach_only_a_device_holding_bot_issues_and_only_its_summaries_carry_issue_count() {
    let seen = sessions(&["handoffs", "issues"]);
    for (label, extra, flags) in [
        ("holder", &["bot:issues"][..], &["issues"][..]),
        ("plain", &[][..], &[][..]),
        ("other opt-ins", &["bot:handoffs", "bot:cards"][..], &["cards", "handoffs"][..]),
    ] {
        let mut grants = vec!["server:read", "bot:read", "bot:write", "chat:read"];
        grants.extend_from_slice(extra);
        let registry = Registry { issue_count: Some(2), ..Registry::default() };
        let host = Host::new(&grants, Bots { registry, ..Bots::sessions(&seen) }).await;
        read_session(&host).await;
        assert_eq!(views(&seen), [view("session", flags), view("openEvents", flags)], "{label}");
        let list = host.get("/bots").await.json().unwrap();
        let detail = host.get("/bots/bot-1").await.json().unwrap();
        let count = (label == "holder").then(|| json!(2));
        assert_eq!(list.get("bots").unwrap().get_index(0).unwrap().get("issueCount"), count.as_ref(), "{label}");
        assert_eq!(detail.get("issueCount"), count.as_ref(), "{label}");
    }
}

/// ts: Bot messaging fields and settings require negotiation and write authority
#[tokio::test]
async fn bot_messaging_fields_and_settings_require_negotiation_and_write_authority() {
    let messaging = || Bots { registry: Registry { messaging: true, ..Registry::default() }, ..Bots::default() };
    let off = json!({"enabled": false});
    for holder in [false, true] {
        let mut grants = CONTROLS.to_vec();
        if holder {
            grants.push("bot:messaging");
        }
        let host = Host::new(&grants, messaging()).await;
        assert_eq!(host.get("/bots/bot-1").await.json().unwrap().get("botMessaging").is_some(), holder);
        assert_eq!(host.get("/bots").await.json().unwrap().get("messaging").is_some(), holder);
        let change = json!({"botMessaging": {"receive": false}});
        let patch = host.send("PATCH", "/bots/bot-1", &[("if-match", "bot_revision_1")], Some(&change)).await;
        assert_eq!(patch.status, if holder { 200 } else { 400 });
        let put = host.send("PUT", "/bots/messaging", &[], Some(&off)).await;
        assert_eq!(put.status, if holder { 200 } else { 403 });
        let settings = |host: &Host| host.bots.names().iter().filter(|name| *name == "updateMessaging").count();
        assert_eq!(settings(&host), usize::from(holder));
        if holder {
            assert_eq!(put.json().unwrap(), off);
            for body in [json!({"enabled": "false"}), json!({"enabled": false, "extra": true}), json!({})] {
                assert_eq!(host.send("PUT", "/bots/messaging", &[], Some(&body)).await.status, 400);
            }
        }
    }
    let read_only = Host::new(&["bot:read", "bot:messaging"], messaging()).await;
    assert_eq!(read_only.send("PUT", "/bots/messaging", &[], Some(&off)).await.status, 403);
    assert!(read_only.bots.names().is_empty());
}

/// ts: access routes negotiate only when wired and require every grant plus an idempotency key
#[tokio::test]
async fn access_routes_negotiate_only_when_wired_and_require_every_grant_plus_an_idempotency_key() {
    let path = "/bots/bot-1/access-requests/access-55/answer";
    let mut seen = Vec::new();
    for (grants, wired, expected) in [
        (vec!["server:read", "bot:read", "bot:write", "bot:access-requests"], true, 200),
        (vec!["server:read", "bot:read", "bot:write"], true, 403),
        (vec!["server:read", "bot:read", "bot:access-requests"], true, 403),
        (vec!["server:read", "bot:write", "bot:access-requests"], true, 403),
        (vec!["server:read", "bot:read", "bot:write", "bot:access-requests"], false, 404),
    ] {
        let supports = ["handoffs", "issues", "issueCount", "accessRequests"];
        let session = sessions(if wired { &supports } else { &supports[..3] });
        let host = Host::new(&grants, Bots::sessions(&session)).await;
        let server = host.server().await;
        assert_eq!(has(&server, "serverCapabilities", "bot:access-requests"), wired);
        let reply = host.post(path, "access-answer-route-55", &json!({"choice": "always"})).await;
        assert_eq!(reply.status, expected, "{grants:?}");
        if expected == 200 {
            assert_eq!(reply.json().unwrap(), json!({"answered": true}));
            assert_eq!(host.post(path, "", &json!({"choice": "once"})).await.status, 400);
        }
        assert_eq!(host.negotiate(&["bot:access-requests"]).await.status, if wired { 200 } else { 404 });
        assert!(names(&server, "features").len() <= MAX_SERVER_FEATURES);
        seen.extend(session.log().as_array().cloned().unwrap());
    }
    assert_eq!(
        Value::Array(seen),
        json!([[
            "answerAccessRequest", DEVICE, "bot-1", "access-55", "access-answer-route-55", {"choice": "always"}
        ]])
    );
}

/// ts: Bot list and detail counts project only issues visible to the device
#[tokio::test]
async fn bot_list_and_detail_counts_project_only_issues_visible_to_the_device() {
    for access in [true, false] {
        let mut grants = vec!["server:read", "bot:read", "bot:issues"];
        if access {
            grants.push("bot:access-requests");
        }
        let session = sessions(&["handoffs", "issues", "issueCount", "accessRequests"]);
        let registry = Registry { issue_count: Some(3), ..Registry::default() };
        let host = Host::new(&grants, Bots { registry, ..Bots::sessions(&session) }).await;
        let expected = json!(if access { 3 } else { 1 });
        let list = host.get("/bots").await.json().unwrap();
        assert_eq!(list.get("bots").unwrap().get_index(0).unwrap().get("issueCount"), Some(&expected));
        let detail = host.get("/bots/bot-1").await.json().unwrap();
        assert_eq!(detail.get("issueCount"), Some(&expected));
    }
}

/// ts: plan routes advertise only when wired, negotiate separately and require every grant plus a key
#[tokio::test]
async fn plan_routes_advertise_only_when_wired_negotiate_separately_and_require_every_grant_plus_a_key() {
    let bot = "bot:00000000-0000-4000-8000-000000000056";
    let path = format!("/bots/{bot}/plans/plan-56/respond");
    let approve = json!({"decision": "approve"});
    let mut seen = Vec::new();
    for (grants, wired, expected) in [
        (vec!["server:read", "bot:read", "bot:write", "bot:plans"], true, 200),
        (vec!["server:read", "bot:read", "bot:write"], true, 403),
        (vec!["server:read", "bot:read", "bot:plans"], true, 403),
        (vec!["server:read", "bot:write", "bot:plans"], true, 403),
        (vec!["server:read", "bot:read", "bot:write", "bot:plans"], false, 404),
    ] {
        let session = sessions(if wired { &["handoffs", "issues", "plans"] } else { &["handoffs", "issues"] });
        let host = Host::new(&grants, Bots::sessions(&session)).await;
        let server = host.server().await;
        assert_eq!(has(&server, "serverCapabilities", "bot:plans"), wired);
        assert!(!has(&server, "features", "bot:plans"));
        assert!(names(&server, "features").len() <= MAX_SERVER_FEATURES);
        let reply = host.post(&path, "plan-answer-route-56", &approve).await;
        assert_eq!(reply.status, expected, "{grants:?}");
        if expected == 200 {
            assert_eq!(reply.json().unwrap(), json!({"planId": "plan-56", "status": "active"}));
            assert_eq!(host.post(&path, "", &approve).await.status, 400);
        }
        assert_eq!(host.negotiate(&["bot:plans"]).await.status, if wired { 200 } else { 404 });
        seen.extend(session.log().as_array().cloned().unwrap());
    }
    assert_eq!(Value::Array(seen), json!([["respondPlan", DEVICE, bot, "plan-56", "plan-answer-route-56", approve]]));
}

/// ts: D allowed routes require grants, bind owners, negotiate separately and reject nonempty Remove
#[tokio::test]
async fn d_allowed_routes_require_grants_bind_owners_negotiate_separately_and_reject_nonempty_remove() {
    let allowed = sessions(&[]);
    let cursor = format!("cur_{}", "A".repeat(43));
    let remove = format!("/bots/{BOT_57}/allowed/rule_1/remove");
    for (grants, wired, read, write) in [
        (vec!["server:read", "bot:read", "bot:write", "bot:allowed"], true, 200, 200),
        (vec!["server:read", "bot:read", "bot:write"], true, 403, 403),
        (vec!["server:read", "bot:read", "bot:allowed"], true, 200, 403),
        (vec!["server:read", "bot:write", "bot:allowed"], true, 403, 403),
        (vec!["server:read", "bot:read", "bot:write", "bot:allowed"], false, 404, 404),
    ] {
        let bots = Bots { allowed: wired.then(|| allowed.clone()), ..Bots::default() };
        let host = Host::new(&grants, bots).await;
        let server = host.server().await;
        assert_eq!(has(&server, "serverCapabilities", "bot:allowed"), wired);
        assert!(!has(&server, "features", "bot:allowed"));
        assert!(names(&server, "features").len() <= MAX_SERVER_FEATURES);
        assert_eq!(host.get(&format!("/bots/{BOT_57}/allowed")).await.status, read, "{grants:?}");
        assert_eq!(host.post(&remove, "", &json!({})).await.status, write, "{grants:?}");
        if write == 200 {
            assert_eq!(host.post(&remove, "", &json!({"deviceId": "another-phone"})).await.status, 400);
        }
        if read == 200 {
            let twice = format!("cursor={cursor}&cursor={cursor}");
            for query in ["cursor=", "cursor=x", &twice, "limit=50"] {
                assert_eq!(host.get(&format!("/bots/bot-1/allowed?{query}")).await.status, 400, "{query}");
            }
        }
        assert_eq!(host.negotiate(&["bot:allowed"]).await.status, if wired { 200 } else { 404 });
    }
    assert_eq!(
        allowed.log(),
        json!([
            ["allowedList", DEVICE, BOT_57, null],
            ["allowedRemove", DEVICE, BOT_57, "rule_1"],
            ["allowedList", DEVICE, BOT_57, null],
        ])
    );
}

/// ts: D shared approval route forwards Always only with the separate wired Bot grant
#[tokio::test]
async fn d_shared_approval_route_forwards_always_only_with_the_separate_wired_bot_grant() {
    let wait = "00000000-0000-4000-8000-000000000157";
    let session = sessions(&[]);
    for (holder, wired, expected) in [(true, true, 200), (false, true, 400), (true, false, 400)] {
        let mut grants = vec!["server:read", "approval:respond", "bot:read", "bot:write"];
        if holder {
            grants.push("bot:allowed");
        }
        let bots = Bots { allowed: wired.then(|| sessions(&[])), ..Bots::sessions(&session) };
        let host = Host::new(&grants, bots).await;
        let body = json!({"decision": "allow", "scope": "always"});
        let reply = host.post(&format!("/approvals/{wait}/respond"), "always-route-key-0057", &body).await;
        assert_eq!(reply.status, expected, "holder {holder}, wired {wired}");
    }
    assert_eq!(
        session.log(),
        json!([["respondApproval", DEVICE, wait, "allow", "always-route-key-0057", "always", true]])
    );
}

/// ts: revision 61 settings-change and suggestion routes need their opt-ins and reach the Bot's own services
#[tokio::test]
async fn revision_61_settings_change_and_suggestion_routes_need_their_opt_ins_and_reach_the_bots_own_services() {
    let bot = "bot:00000000-0000-4000-8000-000000000061";
    let opt_ins = ["bot:settings-changes", "bot:suggestions"];
    let all = vec!["server:read", "bot:read", "bot:write", opt_ins[0], opt_ins[1]];
    let session = sessions(&["settingsChanges", "suggestions"]);
    for (grants, wired, status) in [
        (all.clone(), true, 200),
        (vec!["server:read", "bot:read", "bot:write"], true, 403),
        (vec!["server:read", "bot:write", opt_ins[0], opt_ins[1]], true, 403),
        (all, false, 404),
    ] {
        let served = if wired { session.clone() } else { sessions(&[]) };
        let host = Host::new(&grants, Bots::sessions(&served)).await;
        let server = host.server().await;
        for name in opt_ins {
            assert_eq!(has(&server, "serverCapabilities", name), wired, "{name}");
        }
        assert!(!has(&server, "serverCapabilities", "bot:templates"), "templates need their own port");
        for (path, body) in [
            ("settings-changes/change-1/respond", json!({"decision": "apply"})),
            ("skill-proposals/p-1/respond", json!({"decision": "add"})),
            ("lessons/l-1/respond", json!({"decision": "keep"})),
            ("lessons/l-1/remove", json!({})),
            ("learning/c-1/undo", json!({})),
        ] {
            let reply = host.post(&format!("/bots/{bot}/{path}"), "", &body).await;
            assert_eq!(reply.status, status, "{grants:?} {path}");
        }
        assert_eq!(host.negotiate(&["bot:suggestions"]).await.status, if wired { 200 } else { 404 });
        assert!(wired || served.names().is_empty());
    }
    assert_eq!(
        session.log(),
        json!([
            ["respondSettingsChange", bot, "change-1", {"decision": "apply"}],
            ["respondSkillProposal", bot, "p-1", {"decision": "add"}],
            ["respondLesson", bot, "l-1", {"decision": "keep"}],
            ["removeLesson", bot, "l-1", {}],
            ["undoLearning", bot, "c-1", {}],
        ])
    );
}

/// ts: revision 61 templates: holders read versions, name the version on create, and create with one field
#[tokio::test]
async fn revision_61_templates_holders_read_versions_name_the_version_on_create_and_create_with_one_field() {
    let session = sessions(&["presets", "templates"]);
    let one_field = fixture_file("bot-ux-revision-61.json");
    let one_field = one_field.get("requests").and_then(|requests| requests.get("oneFieldCreate")).cloned().unwrap();
    for holder in [true, false] {
        let mut grants = CONTROLS.to_vec();
        if holder {
            grants.push("bot:templates");
        }
        let host = Host::new(&grants, Bots::sessions(&session)).await;
        let presets = host.get("/bot-presets").await.json().unwrap();
        let versions = json!({"presets": [{"id": "chief", "version": 3}]});
        assert_eq!(presets, if holder { versions } else { json!({"presets": []}) });
        let chief = json!({"presetId": "chief", "version": 3});
        host.post("/bots/from-preset", "template-key-0000000061", &chief).await;
        // The shared fixture's one-field body, decoded by the real parser the Bot service uses.
        let reply = host.post("/bots", "one-field-key-000000061", &one_field).await;
        let bodies = |host: &Host| {
            let calls = host.bots.take();
            let created = calls.into_iter().filter(|(name, _)| name == "create");
            created.map(|(_, args)| args.get_index(2).cloned().unwrap()).collect::<Vec<_>>()
        };
        if !holder {
            // Without the opt-in, the earlier rule stands: purpose and instructions are required.
            assert_eq!(reply.status, 400);
            bodies(&host);
            let mut full = one_field.clone();
            insert(&mut full, &json!({"purpose": "Plans my week", "instructions": "Help me plan."}));
            let reply = host.post("/bots", "full-create-key-0000061", &full).await;
            assert_eq!(reply.status, 201, "a complete request still creates the Bot");
            assert_eq!(bodies(&host).len(), 1);
            continue;
        }
        assert_eq!(reply.status, 201);
        let parsed = parse_bot_create_request(bodies(&host).last().unwrap()).unwrap();
        assert_eq!(parsed.get("purpose"), Some(&json!("")));
        let starter = json!(BOT_STARTER_INSTRUCTIONS);
        assert_eq!(parsed.get("instructions"), Some(&starter), "no instructions start the Bot from the starter text");
    }
    let calls = session.take();
    let versions: Vec<&Value> = calls
        .iter()
        .filter(|(name, _)| name == "createFromPreset")
        .map(|(_, args)| args.get_index(3).unwrap())
        .collect();
    assert_eq!(versions, [&json!(true), &json!(false)]);
    let introduced: Vec<&Value> = calls.iter().filter(|(name, _)| name == "introduceCreated").map(|(_, a)| a).collect();
    assert_eq!(introduced, [&json!(["bot-1"])], "only a holder's one-field Bot introduces itself, once");
}

/// ts: revision 67: a device pages back through a Bot's chat and takes back a queued message, each only with the grants the session needs
#[tokio::test]
async fn revision_67_a_device_pages_back_through_a_bots_chat_and_takes_back_a_queued_message() {
    let seen = sessions(&["activity", "olderEntries", "withdrawQueued"]);
    let entries = "/bots/bot-1/session/entries";
    let withdraw = "/bots/bot-1/queued/42/withdraw";
    let bots = || Bots { registry: Registry { chat_activity: true, ..Registry::default() }, ..Bots::sessions(&seen) };
    let mut grants = FULL.to_vec();
    grants.push("bot:activity");
    let holder = Host::with(typed(DeviceType::Mac, &grants), bots()).await;
    assert_eq!(holder.get(&format!("{entries}?before=entry_9&limit=25")).await.status, 200);
    assert_eq!(holder.get(&format!("{entries}?before=entry_9")).await.status, 200);
    for query in
        ["", "?limit=25", "?before=entry_9&limit=0", "?before=entry_9&limit=201", "?before=a/b", "?before=entry_9&x=1"]
    {
        assert_eq!(holder.get(&format!("{entries}{query}")).await.status, 400, "{query}");
    }
    let receipt = holder.post(withdraw, "withdraw-key-00000001", &json!({})).await;
    assert_eq!(receipt.status, 200);
    assert_eq!(receipt.json().unwrap(), json!({"submissionId": "42", "outcome": "withdrawn"}));
    assert_eq!(holder.post(withdraw, "", &json!({})).await.status, 400);

    // Without bot:activity the queue is never shown, so nothing in it can be taken back; without
    // chat:read the transcript stays closed.
    let grants = ["server:read", "bot:read", "bot:write", "chat:write"];
    let reader = Host::with(typed(DeviceType::Mac, &grants), bots()).await;
    assert_eq!(reader.get(&format!("{entries}?before=entry_9")).await.status, 403);
    assert_eq!(reader.post(withdraw, "withdraw-key-00000001", &json!({})).await.status, 403);
    assert_eq!(
        seen.log(),
        json!([
            ["olderEntries", "bot-1", "entry_9", 25, ["activity"]],
            ["olderEntries", "bot-1", "entry_9", null, ["activity"]],
            ["withdrawQueued", DEVICE, "bot-1", "42", "withdraw-key-00000001", {}],
        ])
    );
}

/// ts: revision 68: only a device holding bot:needs-you reads needsYou on its Bot list, and only where the host wires it
#[tokio::test]
async fn revision_68_only_a_device_holding_bot_needs_you_reads_needs_you_on_its_bot_list_where_wired() {
    let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    for (label, held, wired) in [("holder", true, true), ("older phone", false, true), ("unwired host", true, false)] {
        let mut grants = vec!["server:read", "bot:read"];
        if held {
            grants.push("bot:needs-you");
        }
        let recorded = asked.clone();
        let waiting: BotNeedsYouFn = Arc::new(move |ids| {
            recorded.lock().unwrap().push(ids);
            Box::pin(async { Ok(HashSet::from(["bot-1".to_owned()])) })
        });
        let bots = Bots { needs_you: wired.then_some(waiting), ..Bots::default() };
        let host = Host::with(typed(DeviceType::Android, &grants), bots).await;
        assert_eq!(has(&host.server().await, "serverCapabilities", "bot:needs-you"), wired, "{label}");
        assert_eq!(host.negotiate(&["bot:needs-you"]).await.status, if wired { 200 } else { 404 }, "{label}");
        let list = host.get("/bots").await.json().unwrap();
        let shown = (held && wired).then(|| json!(true));
        assert_eq!(list.get("bots").unwrap().get_index(0).unwrap().get("needsYou"), shown.as_ref(), "{label}");
        // What the device reads still passes the shared parser.
        parse_bot_list(&list).unwrap();
    }
    assert_eq!(*asked.lock().unwrap(), [["bot-1"]], "only the holder's list asks which Bots wait");

    // A failed read lists the Bots without the signal instead of failing the list.
    let failing: BotNeedsYouFn = Arc::new(|_| Box::pin(async { Err(HostError::msg("projection unavailable")) }));
    let bots = Bots { needs_you: Some(failing), ..Bots::default() };
    let host = Host::new(&["server:read", "bot:read", "bot:needs-you"], bots).await;
    let reply = host.get("/bots").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json().unwrap().get("bots").unwrap().get_index(0).unwrap().get("needsYou"), None);
}

/// ts: revision 71: Bot recency reaches only bot:last-active holders, and only where the host wires it
#[tokio::test]
async fn revision_71_bot_recency_reaches_only_bot_last_active_holders_and_only_where_the_host_wires_it() {
    let at = "2026-08-18T18:44:00.000Z";
    let asked: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    for (label, held, wired) in [("holder", true, true), ("older phone", false, true), ("unwired host", true, false)] {
        let mut grants = vec!["server:read", "bot:read"];
        if held {
            grants.push("bot:last-active");
        }
        let recorded = asked.clone();
        let recency: BotRecencyFn = Arc::new(move |ids| {
            recorded.lock().unwrap().push(ids);
            let worked = aiden_remote_proto::time::parse_rfc3339(at, "lastActiveAt").unwrap() as f64;
            let recency = BotRecency { last_active_at: Some(worked), last_turn_end: Some(json!("failed")) };
            Box::pin(async move { Ok(HashMap::from([("bot-1".to_owned(), recency)])) })
        });
        let bots = Bots { recency: wired.then_some(recency), ..Bots::default() };
        let host = Host::new(&grants, bots).await;
        assert_eq!(has(&host.server().await, "serverCapabilities", "bot:last-active"), wired, "{label}");
        assert_eq!(host.negotiate(&["bot:last-active"]).await.status, if wired { 200 } else { 404 }, "{label}");
        let list = parse_bot_list(&host.get("/bots").await.json().unwrap()).unwrap();
        let bot = list.get("bots").unwrap().get_index(0).unwrap();
        let shown = held && wired;
        assert_eq!(bot.get("lastActiveAt"), shown.then(|| json!(at)).as_ref(), "{label}");
        assert_eq!(bot.get("lastTurnEnd"), shown.then(|| json!("failed")).as_ref(), "{label}");
    }
    assert_eq!(*asked.lock().unwrap(), [["bot-1"]], "only the holder's list reads recency");

    // A failed read lists the Bots without recency instead of failing the list.
    let failing: BotRecencyFn = Arc::new(|_| Box::pin(async { Err(HostError::msg("transcript unavailable")) }));
    let bots = Bots { recency: Some(failing), ..Bots::default() };
    let host = Host::new(&["server:read", "bot:read", "bot:last-active"], bots).await;
    let reply = host.get("/bots").await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json().unwrap().get("bots").unwrap().get_index(0).unwrap().get("lastActiveAt"), None);
}

/// ts: revision 71: the session carries memory text only for a device holding both bot:cards and bot:memory-text
#[tokio::test]
async fn revision_71_the_session_carries_memory_text_only_for_a_device_holding_both_opt_ins() {
    let seen = sessions(&[]);
    for opt_ins in [&["bot:cards", "bot:memory-text"][..], &["bot:cards"][..], &["bot:memory-text"][..]] {
        let mut grants = vec!["server:read", "bot:read", "chat:read"];
        grants.extend_from_slice(opt_ins);
        let host = Host::new(&grants, Bots::sessions(&seen)).await;
        assert_eq!(host.get("/bots/bot-1/session").await.status, 200);
    }
    assert_eq!(
        views(&seen),
        [view("session", &["cards", "memoryText"]), view("session", &["cards"]), view("session", &[])]
    );

    // A host without Bot sessions doesn't offer the opt-in.
    let unwired = Host::new(&["server:read", "bot:read"], Bots::default()).await;
    assert!(!has(&unwired.server().await, "serverCapabilities", "bot:memory-text"));
    assert_eq!(unwired.negotiate(&["bot:memory-text"]).await.status, 404);
}
