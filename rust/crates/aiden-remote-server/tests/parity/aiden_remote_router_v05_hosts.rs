//! port-of: main/services/aiden-remote-router.test.ts
//!
//! The host-service cases of the router suite: Bot chats, visual documents, browser recordings,
//! spending, webhook links and simulators. `App` is the TS `fixture(...)`; spending and chat task
//! links run the real `SpendingService` and `TaskLinkWebhook`, as the TS cases do.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_devices::shared::{DeviceActionInput, DeviceHostStatus, DeviceKind, DevicePlatform, DeviceSettings};
use aiden_json::{Object, Value, json};
use aiden_limits::spending_core::{ScopeKind, SpendingDocument, SpendingOwner};
use aiden_limits::spending_service::{SpendingPersistence, SpendingService, SpendingServiceDependencies};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_proto::bot::{parse_bot_spending_list, parse_spending_summary};
use aiden_remote_server::bots::spending::RemoteSpendingService;
use aiden_remote_server::bots::webhooks::{BotRoutineWebhook, BotRoutineWebhookCall, TaskTriggerWebhook};
use aiden_remote_server::bots::{RemoteBotsExtensions, RemoteSpendingHost};
use aiden_remote_server::chats::{
    BotMutationLane, ChatAccess, ChatBackend, ChatBots, ChatBrowserRecordings, ChatCreateOptions, ChatVisualViewer,
    RetainedBotChatAuthorizer, RetainedBotChatRequest,
};
use aiden_remote_server::http::{Reply, ReplyBody};
use aiden_remote_server::router::{Request, RouterExtensions};
use aiden_remote_server::simulators::{
    AidenRemoteSimulator, AidenRemoteSimulatorListing, AidenRemoteSimulatorRelay, SimulatorRouteError,
};
use aiden_remote_server::workspace_artifacts::{VISUAL_VIEWER_CSP, VisualViewerSource};
use aiden_schedule::link_trigger::{
    LinkAdmission, LinkEmitOutcome, LinkLogOptions, TaskLinkWebhook, TaskLinkWebhookDeps,
};
use aiden_schedule::trigger::{ScheduledTaskLinkFilter, ScheduledTaskTrigger};
use aiden_schedule::trigger_book::{TaskLinkLogEntry, TaskTriggerRoutine};
use aiden_schedule::types::{ScheduledTask, ScheduledTaskMode, ScheduledTaskPermission};
use hmac::{Hmac, KeyInit as _, Mac as _};
use pretty_assertions::assert_eq;

use crate::aiden_remote_chats_v05::{NAMED, visuals_message};
use crate::aiden_remote_router::publish_approval;
use crate::aiden_remote_router_v05::{has, names, phone, registry_port};
use crate::bots_fixture::Port;
use crate::support::{App, Auth, Classification, DEVICE, FakeAppControls, Options, calls_with, error_code};

/// Options that add router extensions.
fn extended(mut options: Options, extend: impl FnOnce(&mut RouterExtensions) + 'static) -> Options {
    options.extend = Some(Box::new(extend));
    options
}

async fn server(app: &App) -> Value {
    let reply = app.get("/server").await;
    assert_eq!(reply.status, 200);
    reply.json().unwrap()
}

async fn post(app: &App, path: &str, headers: &[(&str, &str)], body: &Value) -> Reply {
    let request = headers.iter().fold(App::authed("POST", path), |request, (name, value)| request.header(name, value));
    app.send(request.json(body)).await
}

/// The chat store with its transcript reads counted, optionally serving `messages` instead.
struct Watched {
    inner: Arc<dyn ChatBackend>,
    messages: Option<Value>,
    reads: Arc<AtomicUsize>,
}

impl ChatBackend for Watched {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        self.inner.list_summary_metadata()
    }
    fn list_all(&self) -> HostResult<Vec<Object>> {
        self.inner.list_all()
    }
    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        self.inner.list_regular(workspace_id)
    }
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.inner.get(chat_id)?.map(|mut chat| {
            if let Some(messages) = &self.messages {
                chat.insert("messages", messages.clone());
            }
            chat
        }))
    }
    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        self.inner.create(workspace_id, provider_id, model)
    }
    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        options: &ChatCreateOptions,
    ) -> HostResult<Object> {
        self.inner.create_with(workspace_id, provider_id, model, options)
    }
    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        self.inner.append(chat_id, message, provider_id, model)
    }
    fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
        self.inner.read_image(sha256, size)
    }
    fn rename(&self, chat_id: &str, title: &str, revision: &str) -> HostResult<Object> {
        self.inner.rename(chat_id, title, revision)
    }
    fn move_empty(&self, chat_id: &str, workspace_id: &str, revision: &str) -> HostResult<Object> {
        self.inner.move_empty(chat_id, workspace_id, revision)
    }
}

/// Serves `messages` as `chat-1`'s transcript.
fn showing(mut options: Options, messages: Value) -> Options {
    options.backend =
        Some(Box::new(move |inner| Arc::new(Watched { inner, messages: Some(messages), reads: Arc::default() })));
    options
}

// ---------------------------------------------------------------------------------------------
// Visual documents and browser recordings
// ---------------------------------------------------------------------------------------------

/// `visualViewer: true`: the chat shows `html-1`, rendered as a page naming it.
fn viewing(capabilities: &[&'static str], calls: &Arc<Mutex<Vec<String>>>) -> Options {
    let calls = calls.clone();
    let viewer = ChatVisualViewer {
        html_for: Arc::new(|_, media| Box::pin(async move { Ok((media == "html-1").then(|| "<p>Weekly</p>".into())) })),
        render: Arc::new(move |source, shown| {
            let title = match source {
                VisualViewerSource::Html { title, .. } | VisualViewerSource::Ui { title, .. } => title,
            };
            calls.lock().unwrap().push(format!("{title}:{}:{}", shown.scheme, shown.preset));
            Box::pin(async move { Ok(format!("<!DOCTYPE html><title>{title}</title>{}", "<p>Row</p>".repeat(200))) })
        }),
    };
    let mut options = showing(Options::with(capabilities), json!([visuals_message(json!({}))]));
    options.wire_chats = Some(Box::new(move |chats| chats.with_visual_viewer(viewer)));
    options
}

/// ts: visual documents are served to chat readers as revalidatable, compressible HTML
#[tokio::test]
async fn visual_documents_are_served_to_chat_readers_as_revalidatable_compressible_html() {
    let rendered = Arc::default();
    let app = App::new(viewing(&["server:read", "chat:read"], &rendered)).await;
    assert!(has(&server(&app).await, "features", "chat-visual-viewer-v1"));

    let url = "/chats/chat-1/visuals/html-1/document";
    let dark = format!("{url}?scheme=dark&theme=moss");
    let reply = app.send(App::authed("GET", &dark).header("accept-encoding", "identity")).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("text/html; charset=utf-8"));
    assert_eq!(reply.header("content-security-policy"), Some(VISUAL_VIEWER_CSP));
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.header("content-encoding"), None);
    let body = reply.body_bytes();
    assert!(body.starts_with(b"<!DOCTYPE html><title>Weekly total</title>"));
    assert_eq!(*rendered.lock().unwrap(), ["Weekly total:dark:moss"]);

    let etag = reply.header("etag").unwrap().to_owned();
    let unchanged = app.send(App::authed("GET", &dark).header("if-none-match", &etag)).await;
    assert_eq!((unchanged.status, unchanged.body_bytes().len()), (304, 0));

    // Defaults: light Aiden; an unknown preset falls back the same way.
    assert_eq!(app.get(&format!("{url}?theme=aurora")).await.status, 200);
    assert_eq!(rendered.lock().unwrap().last().unwrap(), "Weekly total:light:aiden");

    let zipped = app.send(App::authed("GET", url).header("accept-encoding", "gzip")).await;
    assert_eq!(zipped.header("content-encoding"), Some("gzip"));
    assert!(matches!(zipped.body, ReplyBody::Gzip(_)));
    assert_eq!(zipped.body_bytes(), body);

    for query in ["scheme=sepia", "theme=Bad%20Theme", "scheme=dark&verbose=1", "scheme=dark&scheme=light"] {
        let invalid = app.get(&format!("{url}?{query}")).await;
        assert_eq!((invalid.status, error_code(&invalid).as_str()), (400, "invalid_request"), "{query}");
    }
    let missing = app.get("/chats/chat-1/visuals/missing/document").await;
    assert_eq!((missing.status, error_code(&missing).as_str()), (404, "not_found"));

    let rendered = Arc::default();
    let unreadable = App::new(viewing(&["server:read"], &rendered)).await;
    assert_eq!(unreadable.get(url).await.status, 403);
    assert!(rendered.lock().unwrap().is_empty());

    let older = App::new(Options::with(&["server:read", "chat:read"])).await;
    assert!(!has(&server(&older).await, "features", "chat-visual-viewer-v1"));
    assert_eq!(older.get(url).await.status, 404);
}

/// ts: browser recordings are served to chat readers as no-store video
#[tokio::test]
async fn browser_recordings_are_served_to_chat_readers_as_no_store_video() {
    let reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let recording = |capabilities: &[&'static str]| {
        let reads = reads.clone();
        let recordings = ChatBrowserRecordings {
            read: Arc::new(move |id| {
                let found = (id == NAMED).then(|| ("video/mp4".to_owned(), b"fake mp4".to_vec()));
                reads.lock().unwrap().push(id);
                Box::pin(async move { Ok(found) })
            }),
            named_by_live_run: Some(Arc::new(|chat, id| chat == "chat-1" && id == NAMED)),
        };
        let mut options = Options::with(capabilities);
        options.wire_chats = Some(Box::new(move |chats| chats.with_browser_recordings(recordings)));
        options
    };
    let path = format!("/chats/chat-1/recordings/{NAMED}");

    let app = App::new(recording(&["server:read", "chat:read"])).await;
    assert!(has(&server(&app).await, "features", "chat-browser-recordings-v1"));
    let reply = app.get(&path).await;
    assert_eq!(reply.status, 200);
    assert_eq!(reply.header("content-type"), Some("video/mp4"));
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(reply.body_bytes(), b"fake mp4");
    assert_eq!(std::mem::take(&mut *reads.lock().unwrap()), [NAMED]);
    // The TS fake answers 404 for `elsewhere`; the real service calls that name malformed (400), so
    // the recording it does not have is a well-formed one.
    let elsewhere = NAMED.replace("0f1e2d3c", "ffffffff");
    assert_eq!(app.get(&format!("/chats/chat-1/recordings/{elsewhere}")).await.status, 404);

    let unreadable = App::new(recording(&["server:read"])).await;
    assert_eq!(unreadable.get(&path).await.status, 403);
    assert!(reads.lock().unwrap().is_empty());

    let cli = App::new(Options::with(&["server:read", "chat:read"])).await;
    assert!(!has(&server(&cli).await, "features", "chat-browser-recordings-v1"));
    assert_eq!(cli.get(&path).await.status, 404);
}

// ---------------------------------------------------------------------------------------------
// Spending
// ---------------------------------------------------------------------------------------------

struct NoFile;

impl SpendingPersistence for NoFile {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(None)
    }
    fn save(&self, _document: &SpendingDocument) -> Result<(), String> {
        Ok(())
    }
}

fn ledger(settings: Value) -> Arc<SpendingService> {
    Arc::new(SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(NoFile),
        settings: Arc::new(move || Ok(Some(settings.clone()))),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(aiden_core::FakeClock::new(1_787_166_120_000)),
        zone: Arc::new(aiden_limits::zone::UTC),
        on_error: None,
    }))
}

fn spending_on(options: Options, spending: &Arc<dyn RemoteSpendingHost>) -> Options {
    let bots = RemoteBotsExtensions {
        bots: Some(registry_port(Default::default())),
        spending: Some(spending.clone()),
        ..RemoteBotsExtensions::default()
    };
    extended(options, move |extensions| extensions.bots = bots)
}

fn field<'a>(value: &'a Value, parent: &str, key: &str) -> Option<&'a Value> {
    value.get(parent).and_then(|parent| parent.get(key))
}

/// ts: phones read a chat's and a Bot's spending and allow more once per tap
#[tokio::test]
async fn phones_read_a_chats_and_a_bots_spending_and_allow_more_once_per_tap() {
    let ledger = ledger(json!({"chatUsd": 5, "botMonthUsd": 20}));
    ledger.record(&SpendingOwner::chat("chat-1"), 5.37).unwrap();
    let spending: Arc<dyn RemoteSpendingHost> = Arc::new(RemoteSpendingService::new(
        ledger.clone(),
        Arc::new(|bot| {
            Box::pin(async move {
                if bot == "bot-1" {
                    return Ok(());
                }
                Err(HostError::service(ErrorCode::NotFound, "This Bot no longer exists.", 404))
            })
        }),
    ));
    let grants = ["server:read", "chat:read", "chat:write", "bot:read", "bot:write"];
    let app = App::new(spending_on(phone(&grants), &spending)).await;
    let status = |reply: &Reply| {
        assert_eq!(reply.status, 200);
        parse_spending_summary(&reply.json().unwrap()).unwrap()
    };
    let revision = |summary: &Value| field(summary, "spending", "revision").and_then(Value::as_str).unwrap().to_owned();
    assert!(has(&server(&app).await, "features", "spending-limits-v1"));

    let reached = status(&app.get("/chats/chat-1/spending").await);
    assert_eq!(field(&reached, "spending", "state"), Some(&json!("reached")));
    assert_eq!(field(&reached, "spending", "spentUsd"), Some(&json!(5.37)));
    assert_eq!(field(&reached, "spending", "allowMoreUsd"), Some(&json!(5)));

    let more = "/chats/chat-1/spending/allow-more";
    let tapped = revision(&reached);
    let after = status(&post(&app, more, &[("if-match", &tapped)], &json!({})).await);
    assert_eq!(field(&after, "spending", "state"), Some(&json!("under")));
    assert_eq!(field(&after, "spending", "allowedUsd"), Some(&json!(10)));
    assert!(ledger.block(&SpendingOwner::chat("chat-1")).unwrap().is_none(), "the chat may send again");

    // The same tap again (a retry, or a second phone) adds nothing.
    let repeated = post(&app, more, &[("if-match", &tapped)], &json!({})).await;
    assert_eq!((repeated.status, error_code(&repeated).as_str()), (409, "revision_conflict"));
    let conflict = repeated.json().unwrap();
    let current = field(&conflict, "error", "details").and_then(|details| details.get("currentRevision"));
    assert_eq!(current, Some(&json!(revision(&after).as_str())));
    assert_eq!(ledger.status(ScopeKind::Chat, "chat-1").unwrap().unwrap().extra_usd, 5.0);

    let bad_body = post(&app, more, &[("if-match", &revision(&after))], &json!({"amountUsd": 100})).await;
    assert_eq!(bad_body.status, 400);
    assert_eq!(post(&app, more, &[], &json!({})).await.status, 400);

    let bot = status(&app.get("/bots/bot-1/spending").await);
    for (key, value) in [("period", json!("month")), ("state", json!("under")), ("limitUsd", json!(20))] {
        assert_eq!(field(&bot, "spending", key), Some(&value), "{key}");
    }
    assert!(field(&bot, "spending", "periodStart").is_some() && field(&bot, "spending", "periodEnd").is_some());
    // Allow more acts only at or near the limit.
    let early = post(&app, "/bots/bot-1/spending/allow-more", &[("if-match", &revision(&bot))], &json!({})).await;
    assert_eq!(field(&status(&early), "spending", "allowedUsd"), Some(&json!(20)));
    assert_eq!(app.get("/bots/bot-gone/spending").await.status, 404);

    let read_only = App::new(spending_on(Options::with(&["server:read", "chat:read"]), &spending)).await;
    assert_eq!(read_only.get("/chats/chat-1/spending").await.status, 200);
    assert_eq!(post(&read_only, more, &[("if-match", "sp_any")], &json!({})).await.status, 403);

    let unwired = App::new(Options::with(&["server:read", "chat:read"])).await;
    assert!(!has(&server(&unwired).await, "features", "spending-limits-v1"));
    assert_eq!(unwired.get("/chats/chat-1/spending").await.status, 404);
}

/// ts: revision 71: spend by Bot comes from the ledger, lists only Bots the device can see, and needs bot:read
#[tokio::test]
async fn revision_71_spend_by_bot_comes_from_the_ledger_lists_only_bots_the_device_can_see_and_needs_bot_read() {
    // No chat limit and no Bot limit: the ledger still records what Bots spend.
    let ledger = ledger(json!({}));
    ledger.record(&SpendingOwner::bot("bot-1"), 1.25).unwrap();
    ledger.record(&SpendingOwner::bot("bot-removed"), 4.0).unwrap();
    ledger.record(&SpendingOwner::chat("chat-1"), 9.0).unwrap();
    let spending: Arc<dyn RemoteSpendingHost> =
        Arc::new(RemoteSpendingService::new(ledger, Arc::new(|_| Box::pin(async { Ok(()) }))));
    let app = App::new(spending_on(phone(&["server:read", "bot:read"]), &spending)).await;
    let reply = app.get("/spending/bots?period=current").await;
    assert_eq!(reply.status, 200);
    let list = parse_bot_spending_list(&reply.json().unwrap()).unwrap();
    let bots = list.get("bots").and_then(Value::as_array).unwrap();
    assert_eq!(bots.len(), 1);
    for (key, value) in [("botId", json!("bot-1")), ("spentUsd", json!(1.25)), ("limitUsd", json!(null))] {
        assert_eq!(bots[0].get(key), Some(&value), "{key}");
    }
    assert_eq!(list.get("periodStart"), bots[0].get("periodStart"));
    let at = |key: &str| {
        let text = bots[0].get(key).and_then(Value::as_str).unwrap();
        aiden_remote_proto::time::parse_rfc3339(text, key).unwrap()
    };
    assert!(at("periodEnd") > at("periodStart"));
    // Without a query the current period is meant; any other period is refused.
    assert_eq!(app.get("/spending/bots").await.status, 200);
    assert_eq!(app.get("/spending/bots?period=last").await.status, 400);
    assert_eq!(app.get("/spending/bots?period=current&period=current").await.status, 400);

    let no_bot_read = App::new(spending_on(Options::with(&["server:read", "chat:read"]), &spending)).await;
    assert_eq!(no_bot_read.get("/spending/bots?period=current").await.status, 403);

    // A ledger that can't list Bots (or no spending service at all) has no route.
    let older: Arc<dyn RemoteSpendingHost> = Port::new(&[], |_, _| Ok(json!({})));
    let unwired = App::new(spending_on(phone(&["server:read", "bot:read"]), &older)).await;
    assert_eq!(unwired.get("/spending/bots?period=current").await.status, 404);
    let bots = RemoteBotsExtensions { bots: Some(registry_port(Default::default())), ..Default::default() };
    let none = App::new(extended(phone(&["server:read", "bot:read"]), |extensions| extensions.bots = bots)).await;
    assert_eq!(none.get("/spending/bots?period=current").await.status, 404);
}

// ---------------------------------------------------------------------------------------------
// Bot chats
// ---------------------------------------------------------------------------------------------

/// The Bot mutation lane, counting who entered it.
#[derive(Default)]
struct CountedLane(AtomicUsize);

impl BotMutationLane for CountedLane {
    fn enter(&self, _bot_id: &str) -> BoxFut<'static, Box<dyn Send>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Box::new(()) as Box<dyn Send> })
    }
}

/// What a `botChat: true` fixture observed beyond `app.calls`.
#[derive(Default)]
struct Seen {
    lane: Arc<CountedLane>,
    reads: Arc<AtomicUsize>,
    asked: Arc<Mutex<Vec<RetainedBotChatRequest>>>,
}

/// `fixture({ botChat: true, botChatAuthorization })`.
async fn bot_chat(mut options: Options, authorize: Option<fn(&RetainedBotChatRequest) -> bool>) -> (App, Seen) {
    let seen = Seen::default();
    let asked = seen.asked.clone();
    let authorizer = authorize.map(|authorize| -> RetainedBotChatAuthorizer {
        Arc::new(move |request| {
            let answer = authorize(&request);
            asked.lock().unwrap().push(request);
            Box::pin(async move { Ok(answer) })
        })
    });
    options.bot_chat = Some(ChatBots {
        mutations: seen.lane.clone(),
        retained_authorizer: authorizer,
        turn_preflight: Some(Arc::new(|_| Box::pin(async { Ok(false) }))),
        ..ChatBots::default()
    });
    let reads = seen.reads.clone();
    options.backend = Some(Box::new(move |inner| Arc::new(Watched { inner, messages: None, reads })));
    (App::new(options).await, seen)
}

/// Opens `stream-1` on `chat-1` for the device, with `approval-1` pending on it.
fn open_stream(app: &App) {
    let owner = app.streams.as_ref().unwrap().create(DEVICE, "stream-1", "chat-1", "turn-1").unwrap();
    app.turns.owners.lock().unwrap().insert("stream-1".to_owned(), owner);
    publish_approval(app, "stream-1", None);
}

fn effects(app: &App) -> Vec<String> {
    let calls = app.calls.lock().unwrap();
    calls.iter().filter(|call| ["turn:", "cancel:", "approval:"].iter().any(|p| call.starts_with(p))).cloned().collect()
}

/// The chat as stored, which a refused change leaves alone.
fn stored(app: &App) -> Value {
    Value::Object(ChatBackend::get(app.store.as_ref(), "chat-1").unwrap().unwrap())
}

async fn rename(app: &App, revision: &str, title: &str) -> Reply {
    let request = App::authed("PATCH", "/chats/chat-1").header("if-match", revision).json(&json!({"title": title}));
    app.send(request).await
}

/// ts: Bot chat routes require both device grants and main-owned policy authority
#[tokio::test]
async fn bot_chat_routes_require_both_device_grants_and_main_owned_policy_authority() {
    let base = ["chat:read", "chat:write", "approval:respond"];
    let with = |extra: &[&'static str]| [&base[..], extra].concat();
    let revision = format!("rev_{}", "c".repeat(43));

    let (denied, seen) = bot_chat(Options::with(&base), Some(|_| true)).await;
    open_stream(&denied);
    let chat = denied.get("/chats/chat-1").await;
    assert_eq!((chat.status, error_code(&chat).as_str()), (404, "not_found"));
    let hello = json!({"text": "Hello"});
    let turn = post(&denied, "/chats/chat-1/turns", &[("idempotency-key", "bot-turn-denied-0001")], &hello).await;
    assert_eq!(turn.status, 404);
    assert_eq!(denied.get("/streams/stream-1").await.status, 404);
    let cancel = App::authed("POST", "/streams/stream-1/cancel").header("idempotency-key", "bot-cancel-denied-01");
    assert_eq!(denied.send(cancel).await.status, 404);
    let deny = json!({"decision": "deny"});
    let respond = "/approvals/approval-1/respond";
    let approval = post(&denied, respond, &[("idempotency-key", "bot-approval-denied-01")], &deny).await;
    assert_eq!((approval.status, error_code(&approval).as_str()), (409, "approval_expired"));
    assert!(effects(&denied).is_empty());
    let reads = seen.reads.load(Ordering::SeqCst);
    assert_eq!(reads, 0, "Bot denial must happen from metadata before an effectful payload read");
    assert!(seen.asked.lock().unwrap().is_empty(), "the policy seam cannot substitute for missing device grants");

    let (no_authority, seen) = bot_chat(phone(&with(&["bot:read", "bot:write"])), None).await;
    let chat = no_authority.get("/chats/chat-1").await;
    assert_eq!((chat.status, error_code(&chat).as_str()), (404, "not_found"));
    let body = json!({"text": "Must not run"});
    let key = [("idempotency-key", "bot-no-authority-0001")];
    assert_eq!(post(&no_authority, "/chats/chat-1/turns", &key, &body).await.status, 404);
    let untouched =
        (seen.reads.load(Ordering::SeqCst), seen.lane.0.load(Ordering::SeqCst), effects(&no_authority).len());
    assert_eq!(untouched, (0, 0, 0), "Bot device grants are not enough without main-owned policy authority");

    let (write_only, _) = bot_chat(phone(&with(&["bot:write"])), Some(|_| true)).await;
    let before = stored(&write_only);
    assert_eq!(rename(&write_only, &revision, "Must stay hidden").await.status, 404);
    assert_eq!(stored(&write_only), before);

    let (read_only, _) = bot_chat(phone(&with(&["bot:read"])), Some(|_| true)).await;
    let attachment = format!("att_{}", "a".repeat(43));
    let image = crate::raw_chat_uploads::png();
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(&image);
    let picture = json!({
        "id": attachment.as_str(), "name": "Result.png", "mimeType": "image/png", "kind": "image",
        "size": image.len(), "data": encoded.as_str(),
    });
    let message = json!({
        "id": "message-image-1", "role": "assistant", "content": "Here.", "createdAt": 2_500, "attachments": [picture],
    });
    let meta = aiden_chats::store::AppendMeta { auto_title: false, ..Default::default() };
    read_only.store.append_message("chat-1", &message, meta).unwrap();
    let chat = read_only.get("/chats/chat-1").await;
    assert_eq!(chat.status, 200);
    let chat = chat.json().unwrap();
    assert_eq!(chat.get("botId"), Some(&json!("bot-1")));
    let current = chat.get("revision").and_then(Value::as_str).unwrap();
    assert_eq!(read_only.get(&format!("/chats/chat-1/attachments/{attachment}/content")).await.status, 200);
    let before = stored(&read_only);
    assert_eq!(rename(&read_only, current, "Denied").await.status, 404);
    assert_eq!(stored(&read_only), before);
    assert_eq!(post(&read_only, "/chats/chat-1/attachments", &[], &json!({})).await.status, 404);

    let (allowed, _) = bot_chat(phone(&with(&["bot:read", "bot:write"])), Some(|_| true)).await;
    let current = allowed.get("/chats/chat-1").await.json().unwrap();
    let current = current.get("revision").and_then(Value::as_str).unwrap();
    assert_eq!(rename(&allowed, current, "Allowed").await.status, 200);
    assert_eq!(stored(&allowed).get("title"), Some(&json!("Allowed")));
    let turn = post(&allowed, "/chats/chat-1/turns", &[("idempotency-key", "bot-turn-allowed-0001")], &hello).await;
    assert_eq!(turn.status, 202);
    let stream = allowed.turns.only_stream();
    publish_approval(&allowed, &stream, None);
    let approval = post(&allowed, respond, &[("idempotency-key", "bot-approval-allowed-01")], &deny).await;
    assert_eq!(approval.status, 200);
    let cancel = App::authed("POST", &format!("/streams/{stream}/cancel"));
    assert_eq!(allowed.send(cancel.header("idempotency-key", "bot-cancel-allowed-01")).await.status, 202);
    for effect in ["turn:", "approval:", "cancel:"] {
        assert_eq!(calls_with(&allowed.calls, effect).len(), 1, "{effect}");
    }
}

/// ts: Bot write authority is rechecked inside the mutation gate before effects
#[tokio::test]
async fn bot_write_authority_is_rechecked_inside_the_mutation_gate_before_effects() {
    let grants = ["chat:read", "chat:write", "bot:read", "bot:write"];
    let checks = Arc::new(AtomicUsize::new(0));
    let lane = Arc::new(CountedLane::default());
    let counted = checks.clone();
    let mut options = phone(&grants);
    options.bot_chat = Some(ChatBots {
        mutations: lane.clone(),
        retained_authorizer: Some(Arc::new(move |request| {
            let answer = request.access != ChatAccess::Write || counted.fetch_add(1, Ordering::SeqCst) == 0;
            Box::pin(async move { Ok(answer) })
        })),
        turn_preflight: Some(Arc::new(|_| Box::pin(async { Ok(false) }))),
        ..ChatBots::default()
    });
    let app = App::new(options).await;
    let body = json!({"text": "Must not run after narrowing"});
    let reply = post(&app, "/chats/chat-1/turns", &[("idempotency-key", "bot-policy-race-0001")], &body).await;
    assert_eq!((reply.status, error_code(&reply).as_str()), (404, "not_found"));
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert_eq!(lane.0.load(Ordering::SeqCst), 1);
    assert!(effects(&app).is_empty());
}

/// ts: ordinary move-to-workspace rejects authorized Bot chats
#[tokio::test]
async fn ordinary_move_to_workspace_rejects_authorized_bot_chats() {
    let (app, _) = bot_chat(phone(&["chat:read", "chat:write", "bot:read", "bot:write"]), Some(|_| true)).await;
    let before = stored(&app);
    let revision = format!("rev_{}", "c".repeat(43));
    let headers = [("if-match", revision.as_str()), ("idempotency-key", "bot-move-blocked-0001")];
    let body = json!({"workspaceId": "workspace-2", "confirmedForeground": true});
    let reply = post(&app, "/chats/chat-1/move", &headers, &body).await;
    assert_eq!((reply.status, error_code(&reply).as_str()), (404, "not_found"));
    assert_eq!(stored(&app), before);
}

/// ts: bot chats still require bot authority on progress reads and events
#[tokio::test]
async fn bot_chats_still_require_bot_authority_on_progress_reads_and_events() {
    let paths = ["/chats/chat-1/tasks", "/chats/chat-1/agents", "/chats/chat-1/progress/events?after=0"];
    let progress = |app: &App| {
        ["task-snapshot:", "agent-roster:", "progress-events:"]
            .iter()
            .flat_map(|prefix| calls_with(&app.calls, prefix))
            .collect::<Vec<_>>()
    };
    // Negotiated progress grants but no bot:read never reach a retained Bot chat's projections, and
    // bot:read alone is not enough: the retained Bot chat authorization must also pass.
    let plain = ["server:read", "chat:read", "tasks:read", "agents:read"];
    let without_bot_read = Options { accepts_progress: true, v3: true, ..Options::with(&plain) };
    let reader = ["server:read", "chat:read", "bot:read", "tasks:read", "agents:read"];
    let unauthorized = Options { accepts_progress: true, v3: true, ..phone(&reader) };
    for (options, authorize) in [(without_bot_read, None), (unauthorized, Some((|_| false) as fn(&_) -> bool))] {
        let (app, _) = bot_chat(options, authorize).await;
        for path in paths {
            assert_eq!(app.get(path).await.status, 404, "{path}");
        }
        assert!(progress(&app).is_empty());
    }

    // A fully authorized Bot chat serves progress through the same negotiated-grant path as a
    // workspace chat, without its app controls ever being read.
    let controls = Arc::new(FakeAppControls::default());
    controls.enabled.store(true, Ordering::SeqCst);
    let mut grants = reader.to_vec();
    grants.push("app-controls:read");
    let options = Options { accepts_progress: true, v3: true, app_controls: Some(controls.clone()), ..phone(&grants) };
    let (app, _) = bot_chat(options, Some(|r| r.bot_id == "bot-1" && r.access == ChatAccess::Read)).await;
    for path in paths {
        assert_eq!(app.get(path).await.status, 200, "{path}");
    }
    assert_eq!(
        progress(&app),
        ["task-snapshot:chat-1", "agent-roster:chat-1:", "progress-events:chat-1:0:tasks:read,agents:read"]
    );
    assert_eq!(controls.reads.load(Ordering::SeqCst), 0, "Bot controls must not read");
}

// ---------------------------------------------------------------------------------------------
// Webhook links
// ---------------------------------------------------------------------------------------------

#[derive(Default)]
struct RoutineLink(Mutex<Vec<BotRoutineWebhookCall>>);

impl BotRoutineWebhook for RoutineLink {
    fn call(&self, call: BotRoutineWebhookCall) -> BoxFut<'_, u16> {
        self.0.lock().unwrap().push(call);
        Box::pin(async { 202 })
    }
}

/// A request without device credentials.
fn hook(path: &str, content_type: &str, body: &[u8]) -> Request {
    App::anon("POST", path).header("content-type", content_type).raw_body(body.to_vec())
}

/// ts: a Bot routine link needs no device credential, answers with no body, and never opens other routes
#[tokio::test]
async fn a_bot_routine_link_needs_no_device_credential_answers_with_no_body_and_never_opens_other_routes() {
    let link = Arc::new(RoutineLink::default());
    let bots = RemoteBotsExtensions { routine_webhook: Some(link.clone()), ..RemoteBotsExtensions::default() };
    let options = Options { auth: Auth::Invalid, ..Options::default() };
    let app = App::new(extended(options, move |extensions| extensions.bots = bots)).await;
    let token = "A".repeat(43);
    let path = format!("/hooks/bot-routines/{token}");
    let accepted = app.send(hook(&path, "text/plain", b"ping")).await;
    assert_eq!((accepted.status, accepted.body_bytes().len()), (202, 0));
    let call = BotRoutineWebhookCall {
        token: token.clone(),
        content_type: Some("text/plain".to_owned()),
        body: b"ping".to_vec(),
    };
    assert_eq!(*link.0.lock().unwrap(), [call]);
    assert_eq!(app.send(App::anon("GET", &path)).await.status, 405);
    assert_eq!(app.send(hook(&path, "text/plain", &[b'x'; 17_000])).await.status, 413);
    let server = App::anon("GET", "/server")
        .header("authorization", &format!("Bearer {token}"))
        .header("aiden-protocol-version", "1");
    assert_ne!(app.send(server).await.status, 200, "a routine token is not a device credential");
    assert!(!format!("{:?}", app.logs.lock().unwrap()).contains(&token), "the token never reaches the log");
}

/// `createTaskLinkWebhook`'s dependencies over one task, recording what they were asked.
struct LinkDeps {
    token: String,
    routine: TaskTriggerRoutine,
    secret: Option<String>,
    clock: AtomicU64,
    reads: AtomicUsize,
    emitted: Mutex<Vec<String>>,
    logged: Mutex<Vec<String>>,
}

impl LinkDeps {
    fn new(token: &str, trigger: ScheduledTaskTrigger, secret: Option<&str>) -> Arc<Self> {
        let task = ScheduledTask {
            id: "task-1".into(),
            name: "Link".into(),
            enabled: true,
            mode: ScheduledTaskMode::Llm,
            timezone: "UTC".into(),
            permission: ScheduledTaskPermission::ReadOnly,
            trigger: Some(trigger),
            ..ScheduledTask::default()
        };
        Arc::new(Self {
            token: token.to_owned(),
            routine: TaskTriggerRoutine {
                id: task.id.clone(),
                name: task.name.clone(),
                prompt: String::new(),
                task,
                revision: 1,
                enabled: true,
                seen_event_ids: Vec::new(),
                last_run_at: None,
                day: None,
                held: None,
                running: Vec::new(),
                drop_notices: Vec::new(),
                watch: None,
                check_runs: 0,
                connector_source: None,
                codemode_state: None,
                codemode_runs: None,
                codemode_last_logs: None,
                event_cursor: None,
            },
            secret: secret.map(str::to_owned),
            clock: AtomicU64::new(1_800_000_000_000),
            reads: AtomicUsize::new(0),
            emitted: Mutex::default(),
            logged: Mutex::default(),
        })
    }

    fn advance(&self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl TaskLinkWebhookDeps for LinkDeps {
    fn active(&self) -> bool {
        true
    }
    async fn token_task(&self, token: &str) -> Option<String> {
        (token == self.token).then(|| self.routine.id.clone())
    }
    async fn find_by_token(&self, token: &str) -> Option<TaskTriggerRoutine> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        (token == self.token).then(|| self.routine.clone())
    }
    async fn secret(&self, _task_id: &str) -> Option<String> {
        self.secret.clone()
    }
    async fn emit(&self, _task_id: &str, _event_id: &str, payload: &str) -> Result<LinkEmitOutcome, String> {
        self.emitted.lock().unwrap().push(payload.to_owned());
        Ok(LinkEmitOutcome::Queued)
    }
    async fn log(&self, _task_id: &str, entry: TaskLinkLogEntry, _options: LinkLogOptions) -> Result<(), String> {
        self.logged.lock().unwrap().push(entry.outcome);
        Ok(())
    }
    fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }
}

fn webhook(gap_minutes: u32, signed: bool, filters: Option<Vec<ScheduledTaskLinkFilter>>) -> ScheduledTaskTrigger {
    ScheduledTaskTrigger::Webhook {
        gap_minutes,
        signature_header: signed.then(|| "x-signature-256".to_owned()),
        filters,
        dedupe_path: None,
        include_fields: None,
    }
}

/// The listener's app with `deps`' real task link service behind the router.
async fn link_app(deps: &Arc<LinkDeps>) -> App {
    let port: Arc<dyn TaskTriggerWebhook> = Arc::new(TaskLinkWebhook::new(deps.clone()));
    let bots = RemoteBotsExtensions { task_webhook: Some(port), ..RemoteBotsExtensions::default() };
    let options = Options { auth: Auth::Invalid, ..Options::default() };
    App::new(extended(options, move |extensions| extensions.bots = bots)).await
}

fn sign(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body.as_bytes());
    let hex: String = mac.finalize().into_bytes().iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256={hex}")
}

/// `POST path` as JSON, under `signature` when there is one.
async fn call(app: &App, path: &str, body: &str, signature: Option<&str>) -> Reply {
    let request = hook(path, "application/json", body.as_bytes());
    app.send(match signature {
        Some(signature) => request.header("x-signature-256", signature),
        None => request,
    })
    .await
}

/// ts: a chat task's link answers 405, 404, 429, 415 and 413 in order, checks its signature, and never reads a body for an unknown link
#[tokio::test]
async fn a_chat_tasks_link_answers_in_order_checks_its_signature_and_never_reads_a_body_for_an_unknown_link() {
    /// A body that must stay unread.
    struct Unread;
    impl aiden_remote_server::router::BodySource for Unread {
        fn read(&mut self, _limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>> {
            panic!("an unknown link never gets its body read");
        }
    }
    let token = "T".repeat(43);
    let secret = "s".repeat(64);
    let filters = vec![ScheduledTaskLinkFilter { path: "action".into(), equals: "opened".into() }];
    let deps = LinkDeps::new(&token, webhook(5, true, Some(filters)), Some(&secret));
    let app = link_app(&deps).await;
    let path = format!("/hooks/tasks/{token}");
    assert_eq!(app.send(App::anon("GET", &path)).await.status, 405);
    let mut unknown = hook(&format!("/hooks/tasks/{}", "U".repeat(43)), "application/json", b"");
    unknown.body = Box::new(Unread);
    assert_eq!(app.send(unknown).await.status, 404);
    assert_eq!(app.send(hook(&path, "text/html", b"hi")).await.status, 415);
    let big = format!(r#"{{"action":"opened","text":"{}"}}"#, "x".repeat(300 * 1024));
    assert_eq!(call(&app, &path, &big, None).await.status, 413);
    let opened = r#"{"action":"opened","title":"Fix login"}"#;
    let forged = format!("sha256={}", "0".repeat(64));
    assert_eq!(call(&app, &path, opened, Some(&forged)).await.status, 401);
    let signed = sign(&secret, opened);
    let accepted = call(&app, &path, opened, Some(&signed)).await;
    assert_eq!((accepted.status, accepted.body_bytes().len()), (202, 0));
    let closed = r#"{"action":"closed","title":"Fix login"}"#;
    let closed_signature = sign(&secret, closed);
    let missed = call(&app, &path, closed, Some(&closed_signature)).await;
    assert_eq!(missed.status, 202, "a filter miss looks the same to the caller");
    let titles: Vec<Value> = deps
        .emitted
        .lock()
        .unwrap()
        .iter()
        .map(|payload| aiden_json::parse(payload).unwrap().get("title").cloned().unwrap())
        .collect();
    assert_eq!(titles, [json!("Fix login")]);
    assert_eq!(*deps.logged.lock().unwrap(), ["bad_signature", "ran", "filtered"]);
    // 60 calls a minute, counted before any body is read: the two signed calls used two; the 415,
    // the 413 and the bad signature gave their places back.
    for _ in 2..60 {
        assert_eq!(call(&app, &path, closed, Some(&closed_signature)).await.status, 202);
    }
    assert_eq!(call(&app, &path, opened, None).await.status, 429);
    deps.advance(61_000);
    assert_eq!(call(&app, &path, opened, Some(&signed)).await.status, 202);
    assert!(!format!("{:?}", app.logs.lock().unwrap()).contains(&token), "the link never reaches the log");
}

/// ts: a flood of wrong-type and oversized calls to a chat task's link never blocks its signed sender
#[tokio::test]
async fn a_flood_of_wrong_type_and_oversized_calls_to_a_chat_tasks_link_never_blocks_its_signed_sender() {
    let token = "F".repeat(43);
    let secret = "s".repeat(64);
    let deps = LinkDeps::new(&token, webhook(5, true, None), Some(&secret));
    let app = link_app(&deps).await;
    let path = format!("/hooks/tasks/{token}");
    for _ in 0..70 {
        assert_eq!(app.send(hook(&path, "text/html", b"hi")).await.status, 415);
    }
    let reads = deps.reads.load(Ordering::SeqCst);
    assert!(reads <= 31, "a wrong-type flood stops reading the task once a minute's refusals are reached ({reads})");
    let big = format!(r#"{{"text":"{}"}}"#, "x".repeat(300 * 1024));
    for _ in 0..70 {
        assert_eq!(call(&app, &path, &big, None).await.status, 413);
    }
    let body = r#"{"action":"opened"}"#;
    let signed = call(&app, &path, body, Some(&sign(&secret, body))).await;
    assert_eq!(signed.status, 202, "the signed sender still has its 60 calls");
    assert_eq!(deps.emitted.lock().unwrap().len(), 1);
}

/// ts: a refused link call gives back only its own place, so valid calls never pass 60 in any rolling minute
#[tokio::test]
async fn a_refused_link_call_gives_back_only_its_own_place_so_valid_calls_never_pass_60_in_any_rolling_minute() {
    let token = "R".repeat(43);
    let deps = LinkDeps::new(&token, webhook(1, false, None), None);
    let core = TaskLinkWebhook::new(deps.clone());
    // When each valid call was accepted, counted here rather than read from the limiter.
    let accepted: Mutex<Vec<u64>> = Mutex::default();
    let valid = async |n: usize| {
        let admission = match core.admit(&token, Some("application/json")).await {
            LinkAdmission::Status(status) => return status,
            LinkAdmission::Accepted { admission, .. } => admission,
        };
        let body = format!(r#"{{"n":{n}}}"#);
        let status = core.deliver(&token, Some(&admission), Some("application/json"), None, body.as_bytes()).await;
        if status == 202 {
            accepted.lock().unwrap().push(deps.now_ms());
        }
        status
    };
    let admit_oversized = async || match core.admit(&token, Some("application/json")).await {
        LinkAdmission::Accepted { admission, .. } => admission,
        LinkAdmission::Status(status) => panic!("an oversized call is admitted before its body is read: {status}"),
    };

    // Inside one minute: 30 oversized calls are admitted, then 30 valid ones; the oversized ones
    // finish last and give back exactly their own 30 places.
    let mut early = Vec::new();
    for _ in 0..30 {
        early.push(admit_oversized().await);
    }
    deps.advance(10_000);
    for n in 0..30 {
        assert_eq!(valid(n).await, 202);
    }
    for admission in &early {
        assert_eq!(core.too_large(&token, Some(admission)).await, 413);
    }
    for n in 30..60 {
        assert_eq!(valid(n).await, 202);
    }
    assert_eq!(valid(60).await, 429, "the 61st valid call in the minute waits");

    // Across a minute boundary: 60 oversized calls held until they age out, a new minute of valid
    // calls, then the old bodies finish. Their refunds find nothing of theirs left and free none of
    // the new calls' places.
    deps.advance(61_000);
    let mut held = Vec::new();
    for _ in 0..60 {
        held.push(admit_oversized().await);
    }
    deps.advance(60_001);
    for n in 0..60 {
        assert_eq!(valid(100 + n).await, 202);
    }
    for admission in &held {
        assert_eq!(core.too_large(&token, Some(admission)).await, 413);
    }
    assert_eq!(valid(200).await, 429, "the late refunds did not open more room");
    let accepted = accepted.lock().unwrap();
    let busiest = accepted
        .iter()
        .map(|start| accepted.iter().filter(|at| **at >= *start && **at < start + 60_000).count())
        .max()
        .unwrap();
    assert!(busiest <= 60, "at most 60 valid calls in any rolling minute (saw {busiest})");
}

// ---------------------------------------------------------------------------------------------
// Simulators
// ---------------------------------------------------------------------------------------------

/// `AidenRemoteSimulatorRelay(() => host)`: which audiences have a host, which share, and the
/// phone host's recorded calls.
#[derive(Default)]
pub(crate) struct Simulators {
    /// No audience has a host (`() => null`).
    absent: bool,
    sharing_desktop: bool,
    sharing_phone: bool,
    /// The phone host lists and knows `UDID-1`.
    phone_device: bool,
    calls: Mutex<Vec<Value>>,
}

impl Simulators {
    /// `simulatorHost(sharing)` for both audiences.
    pub(crate) fn desktop(sharing: bool) -> Arc<Self> {
        Arc::new(Self { sharing_desktop: sharing, sharing_phone: sharing, ..Self::default() })
    }

    /// `phoneSimulatorRelay(phoneSharing)`: paired Macs get a separate host that is not sharing.
    fn phone(sharing: bool) -> Arc<Self> {
        Arc::new(Self { sharing_phone: sharing, phone_device: true, ..Self::default() })
    }

    fn absent() -> Arc<Self> {
        Arc::new(Self { absent: true, ..Self::default() })
    }

    fn record(&self, mobile: bool, call: Value) {
        if mobile {
            self.calls.lock().unwrap().push(call);
        }
    }
}

fn udid_1() -> AidenRemoteSimulator {
    AidenRemoteSimulator {
        id: "UDID-1".into(),
        name: "iPhone 17".into(),
        platform: DevicePlatform::Ios,
        version: "iOS 27.0".into(),
        booted: true,
        kind: DeviceKind::Iphone,
    }
}

impl AidenRemoteSimulatorRelay for Simulators {
    fn host_available(&self, _mobile: bool) -> bool {
        !self.absent
    }
    fn sharing(&self, mobile: bool) -> bool {
        if mobile { self.sharing_phone } else { self.sharing_desktop }
    }
    fn listed_device_ids(&self, mobile: bool) -> HashSet<String> {
        let known = mobile && self.phone_device && self.sharing_phone;
        known.then(|| "UDID-1".to_owned()).into_iter().collect()
    }
    fn hub_origin(&self, _mobile: bool) -> Option<String> {
        None
    }
    fn open_hub(&self, mobile: bool, device_id: &str) -> Result<AidenRemoteSimulator, SimulatorRouteError> {
        self.record(mobile, json!(["open", device_id]));
        Ok(udid_1())
    }
    fn shutdown_hub(&self, mobile: bool, device_id: &str) -> Result<(), SimulatorRouteError> {
        self.record(mobile, json!(["shutdown", device_id]));
        Ok(())
    }
    fn settings_of(&self, device_id: &str) -> Result<DeviceSettings, SimulatorRouteError> {
        self.record(true, json!(["settings", device_id]));
        Ok(DeviceSettings::default())
    }
    fn action_of(&self, mobile: bool, _input: DeviceActionInput) -> Result<DeviceSettings, SimulatorRouteError> {
        self.record(mobile, json!(["action"]));
        Ok(DeviceSettings::default())
    }
    fn list(&self, mobile: bool, chat_id: Option<&str>) -> Result<AidenRemoteSimulatorListing, SimulatorRouteError> {
        self.record(mobile, json!(["list", chat_id.map_or(Value::Null, |chat| json!({"chatId": chat}))]));
        Ok(AidenRemoteSimulatorListing {
            sharing: self.sharing(mobile),
            status: DeviceHostStatus::Ready,
            detail: None,
            devices: if mobile && self.phone_device { vec![udid_1()] } else { Vec::new() },
            chat_device_ids: chat_id.map(|_| vec!["UDID-1".to_owned()]),
        })
    }
}

async fn simulated(options: Options, simulators: Option<&Arc<Simulators>>) -> App {
    let relay = simulators.map(|relay| relay.clone() as Arc<dyn AidenRemoteSimulatorRelay>);
    App::new(extended(options, move |extensions| extensions.simulators = relay)).await
}

fn desktop(device_type: DeviceType, capabilities: &[&'static str]) -> Options {
    Options { device_type, ..Options::with(capabilities) }
}

async fn negotiate(app: &App, capability: &str) -> Reply {
    post(app, "/device/capabilities", &[], &json!({"accepts": [capability]})).await
}

const HUB: &str = "/simulators/hub/vendor/serve-sim/helper/ws?device=UDID-1";

/// The status of a WebSocket upgrade of `path`.
async fn upgrade(app: &App, request: Request) -> u16 {
    let request = request
        .header("upgrade", "websocket")
        .header("connection", "Upgrade")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==");
    app.send(request).await.status
}

/// ts: only paired desktops negotiate simulator control, and only where it exists
#[tokio::test]
async fn only_paired_desktops_negotiate_simulator_control_and_only_where_it_exists() {
    let relay = Simulators::desktop(true);
    let phone = simulated(Options::default(), Some(&relay)).await;
    let refused = negotiate(&phone, "simulators:control").await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    assert!(calls_with(&phone.calls, "device-capabilities:").is_empty());

    let mac = simulated(desktop(DeviceType::Mac, &["server:read"]), Some(&relay)).await;
    assert_eq!(negotiate(&mac, "simulators:control").await.status, 200);
    assert_eq!(*mac.calls.lock().unwrap(), [format!("device-capabilities:{DEVICE}:simulators:control")]);

    for simulators in [None, Some(Simulators::absent())] {
        let off = simulated(desktop(DeviceType::Mac, &["server:read"]), simulators.as_ref()).await;
        assert_eq!(negotiate(&off, "simulators:control").await.status, 404);
        // A phone gets the same refusal whether or not this Mac has simulators.
        let phone_off = simulated(Options::default(), simulators.as_ref()).await;
        let refused = negotiate(&phone_off, "simulators:control").await;
        assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    }
}

/// ts: simulator routes require a desktop holding simulator control
#[tokio::test]
async fn simulator_routes_require_a_desktop_holding_simulator_control() {
    let relay = Simulators::desktop(false);
    let granted = ["server:read", "simulators:control"];
    let phone = simulated(Options::with(&granted), Some(&relay)).await;
    let refused = phone.get("/simulators").await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    // TS pairs this one without a type; here every device has one, and only Macs and Linux PCs count.
    let tablet = simulated(desktop(DeviceType::Ipad, &granted), Some(&relay)).await;
    assert_eq!(tablet.get("/simulators").await.status, 403);
    let ungranted = simulated(desktop(DeviceType::Mac, &["server:read"]), Some(&relay)).await;
    assert_eq!(ungranted.get("/simulators").await.status, 403);

    let linux = simulated(desktop(DeviceType::Linux, &granted), Some(&relay)).await;
    let listed = linux.get("/simulators").await;
    assert_eq!(listed.status, 200);
    assert_eq!(listed.json().unwrap(), json!({"sharing": false, "status": "ready", "devices": []}));
    let opened = post(&linux, "/simulators/open", &[], &json!({"deviceId": "UDID-1"})).await;
    assert_eq!(opened.status, 404);
    assert!(linux.logs.lock().unwrap().iter().any(|entry| entry.route == "simulators"));
}

/// ts: hub WebSocket upgrades authenticate before reaching the relay
#[tokio::test]
async fn hub_web_socket_upgrades_authenticate_before_reaching_the_relay() {
    let relay = Simulators::desktop(true);
    let granted = ["server:read", "simulators:control"];
    let phone = simulated(Options::with(&granted), Some(&relay)).await;
    assert_eq!(upgrade(&phone, App::authed("GET", HUB)).await, 403);

    let mac = simulated(desktop(DeviceType::Mac, &granted), Some(&relay)).await;
    assert_eq!(upgrade(&mac, App::anon("GET", HUB)).await, 400);
    let foreign = App::authed("GET", HUB).header("origin", "https://evil.example");
    assert_eq!(upgrade(&mac, foreign).await, 403);
    assert_eq!(upgrade(&mac, App::authed("GET", "/chats")).await, 404);
    // Authenticated, but the device is not in this Mac's listing.
    assert_eq!(upgrade(&mac, App::authed("GET", HUB)).await, 404);
    {
        let logs = mac.logs.lock().unwrap();
        // A relay refusal is logged with its real status, never as a switch.
        let logged: Vec<(&str, u16)> = logs.iter().map(|entry| (entry.route, entry.status)).collect();
        assert_eq!(logged, [400, 403, 404, 404].map(|status| ("simulatorHub", status)));
        assert!(logs.iter().all(|entry| entry.route_path.is_none()));
    }

    let blocked = simulated(desktop(DeviceType::Mac, &granted), Some(&relay)).await;
    blocked.devices.blocked.store(true, Ordering::SeqCst);
    assert_eq!(upgrade(&blocked, App::authed("GET", HUB)).await, 403);
}

/// ts: the simulator vocabulary is advertised only to paired desktops
#[tokio::test]
async fn the_simulator_vocabulary_is_advertised_only_to_paired_desktops() {
    let relay = Simulators::desktop(true);
    for (device_type, simulators, expected) in [
        (DeviceType::Mac, relay.clone(), true),
        (DeviceType::Linux, relay.clone(), true),
        (DeviceType::Iphone, relay, false),
        (DeviceType::Mac, Simulators::absent(), false),
    ] {
        let options = Options { accepts_progress: true, ..desktop(device_type, &["server:read"]) };
        let app = simulated(options, Some(&simulators)).await;
        let offered = server(&app).await;
        assert!(!names(&offered, "serverCapabilities").is_empty());
        assert_eq!(has(&offered, "serverCapabilities", "simulators:control"), expected, "{device_type:?}");
    }
}

/// ts: a phone learns of and negotiates the simulator viewer only where this Mac has simulators
#[tokio::test]
async fn a_phone_learns_of_and_negotiates_the_simulator_viewer_only_where_this_mac_has_simulators() {
    let relay = Simulators::phone(true);
    let progress = |device_type| Options { accepts_progress: true, ..desktop(device_type, &["server:read"]) };
    for device_type in [DeviceType::Iphone, DeviceType::Ipad] {
        let phone = simulated(progress(device_type), Some(&relay)).await;
        let offered = server(&phone).await;
        assert!(has(&offered, "features", "mobile-simulators-v1"), "{device_type:?}");
        assert!(has(&offered, "serverCapabilities", "simulators:mobile"), "{device_type:?}");
        assert!(!has(&offered, "serverCapabilities", "simulators:control"), "{device_type:?}");
        assert_eq!(negotiate(&phone, "simulators:mobile").await.status, 200);
        assert_eq!(*phone.calls.lock().unwrap(), [format!("device-capabilities:{DEVICE}:simulators:mobile")]);
    }
    // Desktops control simulators with simulators:control and are refused the phone grant.
    let mac = simulated(progress(DeviceType::Mac), Some(&relay)).await;
    let offered = server(&mac).await;
    assert!(!has(&offered, "features", "mobile-simulators-v1"));
    assert!(!has(&offered, "serverCapabilities", "simulators:mobile"));
    let refused = negotiate(&mac, "simulators:mobile").await;
    assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"));
    assert!(calls_with(&mac.calls, "device-capabilities:").is_empty());

    for simulators in [None, Some(Simulators::absent())] {
        let phone = simulated(Options::default(), simulators.as_ref()).await;
        assert!(!has(&server(&phone).await, "features", "mobile-simulators-v1"));
        assert_eq!(negotiate(&phone, "simulators:mobile").await.status, 404);
    }
}

/// ts: a phone holding the viewer grant lists, opens and shuts down under its own consent, and nothing else
#[tokio::test]
async fn a_phone_holding_the_viewer_grant_lists_opens_and_shuts_down_under_its_own_consent_and_nothing_else() {
    let relay = Simulators::phone(true);
    let grants = ["server:read", "chat:read", "simulators:mobile"];
    let phone = simulated(Options::with(&grants), Some(&relay)).await;
    // Paired Macs are not shared with here; the phone's own consent lets it in.
    let listed = phone.get("/simulators").await;
    assert_eq!(listed.status, 200);
    assert_eq!(listed.json().unwrap().get("sharing"), Some(&json!(true)));
    let scoped = phone.get("/simulators?chatId=chat-1").await;
    assert_eq!(scoped.status, 200);
    assert_eq!(scoped.json().unwrap().get("chatDeviceIds"), Some(&json!(["UDID-1"])));
    for query in ["chatId=", "chatId=chat-1&chatId=chat-2", "chat=chat-1", "chatId=..%2Fsecret"] {
        assert_eq!(phone.get(&format!("/simulators?{query}")).await.status, 400, "{query}");
    }
    for route in ["open", "shutdown"] {
        let reply = post(&phone, &format!("/simulators/{route}"), &[], &json!({"deviceId": "UDID-1"})).await;
        assert_eq!(reply.status, 200, "{route}");
    }
    for route in ["settings", "action"] {
        let body = json!({"deviceId": "UDID-1", "type": "setAppearance", "value": "dark"});
        let refused = post(&phone, &format!("/simulators/{route}"), &[], &body).await;
        assert_eq!((refused.status, error_code(&refused).as_str()), (403, "capability_denied"), "{route}");
    }
    assert_eq!(
        Value::Array(relay.calls.lock().unwrap().clone()),
        json!([["list", null], ["list", {"chatId": "chat-1"}], ["open", "UDID-1"], ["shutdown", "UDID-1"]])
    );

    // Reading a chat's simulators needs chat:read and a chat the phone can see.
    let no_chat_read = simulated(Options::with(&["server:read", "simulators:mobile"]), Some(&relay)).await;
    assert_eq!(no_chat_read.get("/simulators?chatId=chat-1").await.status, 403);
    assert_eq!(no_chat_read.get("/simulators").await.status, 200);
    let gated = Options { classification_gate: true, ..Options::with(&grants) };
    let missing_chat = simulated(gated, Some(&relay)).await;
    *missing_chat.classification.as_ref().unwrap().mode.lock().unwrap() = Classification::Missing;
    assert_eq!(missing_chat.get("/simulators?chatId=chat-1").await.status, 404);
    // A Bot chat outside the phone's Bot audience is as invisible as on every other chat route.
    let bot_chat = Options { bot_chat: Some(ChatBots::default()), ..Options::with(&grants) };
    let other_bot = simulated(bot_chat, Some(&relay)).await;
    assert_eq!(other_bot.get("/simulators?chatId=chat-1").await.status, 404);

    // The phone grant never reaches a desktop, and simulator control never reaches a phone.
    for (device_type, capability) in
        [(DeviceType::Mac, "simulators:mobile"), (DeviceType::Iphone, "simulators:control")]
    {
        let forged = simulated(desktop(device_type, &["server:read", capability]), Some(&relay)).await;
        assert_eq!(forged.get("/simulators").await.status, 403, "{device_type:?} holding {capability}");
    }
}

/// ts: a phone's consent is its own: Share with Aiden On The Go off keeps phones out while Macs stay in
#[tokio::test]
async fn a_phones_consent_is_its_own_share_with_aiden_on_the_go_off_keeps_phones_out_while_macs_stay_in() {
    let relay = Simulators::phone(false);
    let phone = simulated(Options::with(&["server:read", "simulators:mobile"]), Some(&relay)).await;
    let listed = phone.get("/simulators").await.json().unwrap();
    assert_eq!(listed, json!({"sharing": false, "status": "ready", "devices": []}));
    let opened = post(&phone, "/simulators/open", &[], &json!({"deviceId": "UDID-1"})).await;
    assert_eq!(opened.status, 404);
    assert_eq!(*relay.calls.lock().unwrap(), [json!(["list", null])]);
}

/// ts: a phone's hub WebSocket upgrade authenticates with the viewer grant and keeps the phone scope
#[tokio::test]
async fn a_phones_hub_web_socket_upgrade_authenticates_with_the_viewer_grant_and_keeps_the_phone_scope() {
    let relay = Simulators::phone(true);
    let phone = simulated(Options::with(&["server:read", "simulators:mobile"]), Some(&relay)).await;
    // Authenticated and in scope: the relay answers with its own refusal because no hub is running.
    assert_eq!(upgrade(&phone, App::authed("GET", HUB)).await, 404);
    // The device list socket is a desktop route.
    assert_eq!(upgrade(&phone, App::authed("GET", "/simulators/hub/api/devices/ws")).await, 403);
    let ungranted = simulated(Options::with(&["server:read"]), Some(&relay)).await;
    assert_eq!(upgrade(&ungranted, App::authed("GET", HUB)).await, 403);
}
