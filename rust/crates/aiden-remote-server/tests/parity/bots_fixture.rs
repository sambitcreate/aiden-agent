//! Shared fixtures for the Bot route tests: a device whose grants can change while a request is
//! held, and one recording port that stands in for the host's Bot services (the TS tests pass
//! object literals for the same dependencies). The routes under test are always the real `Router`.

#![allow(dead_code, reason = "each suite uses part of the fixture")]

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::state::{AuthenticatedDevice, DeviceType};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::{Capability, ErrorCode};
use aiden_remote_server::bots::{
    BotImageContent, BotNotificationAudience, BotSessionAudience, RemoteBotAllowedHost, RemoteBotSessionHost,
    RemoteBotsExtensions, RemoteBotsHost, RemoteSpendingHost,
};
use aiden_remote_server::devices::{Authorization, Devices};
use aiden_remote_server::http::Reply;
use aiden_remote_server::router::{Router, RouterDeps, RouterExtensions};
use aiden_remote_server::sse::{SseCursor, SseTiming};
use base64::Engine as _;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::support::{App, CountingRandom, token};

/// A device whose grants, negotiation and revocation the test changes between (or during) requests.
pub struct LiveDevice {
    pub id: String,
    pub device_type: DeviceType,
    pub capabilities: Mutex<Vec<Capability>>,
    pub accepts_bot: AtomicBool,
    pub revoked: AtomicBool,
}

impl LiveDevice {
    pub fn new(id: &str, capabilities: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            id: id.to_owned(),
            device_type: DeviceType::Iphone,
            capabilities: Mutex::new(caps(capabilities)),
            accepts_bot: AtomicBool::new(true),
            revoked: AtomicBool::new(false),
        })
    }

    pub fn set(&self, capabilities: &[&str]) {
        *self.capabilities.lock().unwrap() = caps(capabilities);
    }

    pub fn without(&self, capability: &str) {
        self.capabilities.lock().unwrap().retain(|held| held.as_str() != capability);
    }
}

pub fn caps(names: &[&str]) -> Vec<Capability> {
    names.iter().map(|name| Capability::parse(name).unwrap_or_else(|| panic!("unknown capability {name}"))).collect()
}

impl Devices for LiveDevice {
    fn authenticate<'a>(&'a self, credential: &'a str) -> BoxFut<'a, HostResult<Option<AuthenticatedDevice>>> {
        let device = (credential == token()).then(|| AuthenticatedDevice {
            id: self.id.clone(),
            name: "iPhone".to_owned(),
            device_type: self.device_type,
            capabilities: self.capabilities.lock().unwrap().clone(),
            accepts_bot_capabilities: self.accepts_bot.load(Ordering::SeqCst),
            accepts_progress_capabilities: false,
            revoked: self.revoked.load(Ordering::SeqCst),
        });
        Box::pin(async move { Ok(device) })
    }

    fn acquire(&self, _device_id: &str, _tracks_mutation: bool) -> HostResult<Authorization> {
        if self.revoked.load(Ordering::SeqCst) {
            return Err(HostError::service(ErrorCode::CredentialRevoked, "Device revoked.", 403));
        }
        Ok(Box::new(()))
    }

    fn update_device_name<'a>(&'a self, _id: &'a str, name: &'a str) -> BoxFut<'a, HostResult<Option<String>>> {
        Box::pin(async move { Ok(Some(name.to_owned())) })
    }

    fn upgrade_capabilities<'a>(
        &'a self,
        _id: &'a str,
        accepts: &'a [String],
    ) -> BoxFut<'a, HostResult<Option<Vec<Capability>>>> {
        let mut held = self.capabilities.lock().unwrap();
        held.extend(accepts.iter().filter_map(|name| Capability::parse(name)));
        let held = held.clone();
        Box::pin(async move { Ok(Some(held)) })
    }
}

/// `createAidenRemoteRequestHandler({ devices, ...extensions })` with nothing else wired.
pub fn bare_router(device: Arc<LiveDevice>, bots: RemoteBotsExtensions) -> Router {
    Router::new(RouterDeps {
        instance_id: "instance-test".to_owned(),
        display_name: Arc::new(|| "Host".to_owned()),
        app_version: "0.64.0".to_owned(),
        platform: Some("mac".to_owned()),
        host_platform: "darwin",
        host_kind: "desktop",
        connection_mode: Arc::new(|| "lan".to_owned()),
        devices: device,
        pairing: None,
        chats: None,
        streams: None,
        workspaces: None,
        models: None,
        usage: None,
        now: Arc::new(|| 10_000),
        random: Arc::new(CountingRandom::default()),
        log: Arc::new(|_| {}),
        sse: SseTiming::default(),
        shutdown: CancellationToken::new(),
    })
    .with_extensions(RouterExtensions { bots, ..RouterExtensions::default() })
}

/// `serverCapabilities` of `GET /server`.
pub async fn advertised(router: &Router) -> HashSet<String> {
    let reply = router.handle(App::authed("GET", "/server")).await;
    assert_eq!(reply.status, 200);
    let info = reply.json().unwrap();
    let listed = info.get("serverCapabilities").and_then(Value::as_array).cloned().unwrap_or_default();
    listed.iter().filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Sends one JSON request.
pub async fn call(router: &Router, method: &str, path: &str, body: Option<&Value>) -> Reply {
    let request = App::authed(method, path);
    router
        .handle(match body {
            Some(body) => request.json(body),
            None => request,
        })
        .await
}

/// `barrier()`: the port announces it was entered, then waits for the test.
#[derive(Clone, Default)]
pub struct Barrier {
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

impl Barrier {
    pub async fn entered(&self) {
        tokio::time::timeout(std::time::Duration::from_secs(10), self.entered.notified())
            .await
            .expect("the held call never started");
    }

    pub fn release(&self) {
        self.release.notify_one();
    }

    pub async fn block(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }
}

type Respond = Arc<dyn Fn(&str, &Value) -> HostResult<Value> + Send + Sync>;

/// A recording port: every method records `(name, args)` and answers through `respond`.
pub struct Port {
    pub supports: Mutex<HashSet<&'static str>>,
    pub calls: Mutex<Vec<(String, Value)>>,
    pub gate: Mutex<Option<Barrier>>,
    respond: Respond,
}

impl Port {
    pub fn new(
        supports: &[&'static str],
        respond: impl Fn(&str, &Value) -> HostResult<Value> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            supports: Mutex::new(supports.iter().copied().collect()),
            calls: Mutex::default(),
            gate: Mutex::default(),
            respond: Arc::new(respond),
        })
    }

    /// The recorded calls as `[[name, ...args], ...]`, which are taken.
    pub fn log(&self) -> Value {
        let calls = self.take().into_iter().map(|(name, args)| {
            let args = args.as_array().cloned().unwrap_or_default();
            Value::Array(std::iter::once(Value::from(name)).chain(args).collect())
        });
        Value::Array(calls.collect())
    }

    /// Answers every call with `{}`.
    pub fn silent(supports: &[&'static str]) -> Arc<Self> {
        Self::new(supports, |_, _| Ok(json!({})))
    }

    /// The recorded method names.
    pub fn names(&self) -> Vec<String> {
        self.calls.lock().unwrap().iter().map(|(name, _)| name.clone()).collect()
    }

    /// Takes the recorded calls.
    pub fn take(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    fn has(&self, feature: &str) -> bool {
        self.supports.lock().unwrap().contains(feature)
    }

    fn call(&self, name: &str, args: Value) -> BoxFut<'_, HostResult<Value>> {
        let name = name.to_owned();
        Box::pin(async move {
            self.calls.lock().unwrap().push((name.clone(), args.clone()));
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.block().await;
            }
            (self.respond)(&name, &args)
        })
    }

    fn unit(&self, name: &str, args: Value) -> BoxFut<'_, HostResult<()>> {
        let answer = self.call(name, args);
        Box::pin(async move { answer.await.map(|_| ()) })
    }

    /// `{ mimeType, data }`, with the data sent as text (or `base64`).
    fn image(&self, name: &str, args: Value) -> BoxFut<'_, HostResult<BotImageContent>> {
        let answer = self.call(name, args);
        Box::pin(async move {
            let answer = answer.await?;
            let text = |key: &str| answer.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let bytes = match answer.get("base64").and_then(Value::as_str) {
                Some(encoded) => base64::engine::general_purpose::STANDARD.decode(encoded).unwrap(),
                None => text("data").into_bytes(),
            };
            Ok(BotImageContent { mime_type: text("mimeType"), bytes })
        })
    }
}

/// The flags an audience holds, by their TS option names.
pub fn audience_flags(audience: &BotSessionAudience) -> BTreeSet<&'static str> {
    [
        ("cards", audience.cards),
        ("activity", audience.activity),
        ("handoffs", audience.handoffs),
        ("handoffNotes", audience.handoff_notes),
        ("handoffOnMac", audience.handoff_on_mac),
        ("images", audience.images),
        ("memoryText", audience.memory_text),
        ("issues", audience.issues),
        ("accessRequests", audience.access_requests),
        ("plans", audience.plans),
        ("allowed", audience.allowed),
        ("peers", audience.peers),
        ("approvalCards", audience.approval_cards),
        ("approvalPlainWords", audience.approval_plain_words),
        ("settingsChanges", audience.settings_changes),
        ("suggestions", audience.suggestions),
    ]
    .into_iter()
    .filter_map(|(name, held)| held.then_some(name))
    .collect()
}

fn flags(audience: &BotSessionAudience) -> Value {
    Value::Array(audience_flags(audience).into_iter().map(Value::from).collect())
}

impl RemoteBotsHost for Port {
    fn list(&self) -> BoxFut<'_, HostResult<Value>> {
        self.call("list", json!([]))
    }
    fn get<'a>(&'a self, bot_id: &'a str, device_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("get", json!([bot_id, device_id]))
    }
    fn create<'a>(&'a self, device_id: &'a str, key: &'a str, body: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        self.call("create", json!([device_id, key, body.clone()]))
    }
    fn update_identity<'a>(
        &'a self,
        bot_id: &'a str,
        revision: &'a str,
        body: &'a Value,
        device_id: &'a str,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("updateIdentity", json!([bot_id, revision, body.clone(), device_id]))
    }
    fn capability_catalog<'a>(&'a self, device_id: &'a str, bot_id: Option<&'a str>) -> BoxFut<'a, HostResult<Value>> {
        self.call("capabilityCatalog", json!([device_id, bot_id.map_or(Value::Null, Value::from)]))
    }
    fn update_access<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        revision: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("updateAccess", json!([device_id, bot_id, revision, body.clone()]))
    }
    fn create_chat<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("createChat", json!([device_id, bot_id, key, body.clone()]))
    }
    fn supports_delete(&self) -> bool {
        self.has("delete")
    }
    fn delete<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<()>> {
        self.unit("delete", json!([bot_id, revision]))
    }
    fn supports_conversations(&self) -> bool {
        self.has("conversations")
    }
    fn list_conversations<'a>(&'a self, device_id: &'a str, query: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        self.call("listConversations", json!([device_id, query.clone()]))
    }
    fn supports_avatars(&self) -> bool {
        self.has("avatars")
    }
    fn avatar_content<'a>(
        &'a self,
        bot_id: &'a str,
        asset_revision: &'a str,
    ) -> BoxFut<'a, HostResult<BotImageContent>> {
        self.image("avatarContent", json!([bot_id, asset_revision]))
    }
    fn put_avatar<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        revision: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("putAvatar", json!([device_id, bot_id, revision, key, body.clone()]))
    }
    fn delete_avatar<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("deleteAvatar", json!([bot_id, revision]))
    }
    fn supports_chat_activity(&self) -> bool {
        self.has("chatActivity")
    }
    fn supports_bot_messaging(&self) -> bool {
        self.has("messaging")
    }
    fn update_messaging<'a>(&'a self, settings: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        self.call("updateMessaging", json!([settings.clone()]))
    }
}

/// `openEvents` answers with a cursor that has already ended.
struct EndedEvents;

impl SseCursor for EndedEvents {
    fn pull(&mut self) -> aiden_remote_host::streams::Pull {
        aiden_remote_host::streams::Pull::End
    }
    fn changed(&mut self) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async { false })
    }
    fn close(&mut self, _finished: bool) {}
}

impl RemoteBotSessionHost for Port {
    fn session<'a>(&'a self, bot_id: &'a str, audience: BotSessionAudience) -> BoxFut<'a, HostResult<Value>> {
        self.call("session", json!([bot_id, flags(&audience)]))
    }
    fn open_events<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        audience: BotSessionAudience,
        last_event_id: Option<&'a str>,
        admit: &'a (dyn Fn() -> HostResult<()> + Send + Sync),
    ) -> BoxFut<'a, HostResult<Box<dyn SseCursor>>> {
        let mut options = flags(&audience);
        if let (Some(options), Some(last)) = (options.as_array_mut(), last_event_id) {
            options.push(json!({ "lastEventId": last }));
        }
        let opened = self.call("openEvents", json!([device_id, bot_id, options]));
        Box::pin(async move {
            opened.await?;
            admit()?;
            self.calls.lock().unwrap().push(("registered".to_owned(), json!([])));
            Ok(Box::new(EndedEvents) as Box<dyn SseCursor>)
        })
    }
    fn send<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("send", json!([device_id, bot_id, key, body.clone(), handoffs]))
    }
    fn resume<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
        routine_models: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("resume", json!([device_id, bot_id, key, body.clone(), handoffs, routine_models]))
    }
    fn dismiss<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("dismiss", json!([device_id, bot_id, key, body.clone(), handoffs]))
    }
    fn stop<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("stop", json!([device_id, bot_id, key, body.clone(), handoffs]))
    }
    fn answer_question<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
        handoffs: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("answerQuestion", json!([device_id, bot_id, wait_id, key, body.clone(), handoffs]))
    }
    /// Bot waits are UUIDs; `approval-…` ids belong to chats.
    fn owns_approval(&self, approval_id: &str) -> bool {
        uuid::Uuid::parse_str(approval_id).is_ok()
    }
    fn respond_approval<'a>(
        &'a self,
        device_id: &'a str,
        approval_id: &'a str,
        decision: &'a str,
        key: &'a str,
        scope: Option<&'a str>,
        allowed: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        let scope = scope.map_or(Value::Null, Value::from);
        self.call("respondApproval", json!([device_id, approval_id, decision, key, scope, allowed]))
    }
    fn list_routines<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("listRoutines", json!([bot_id]))
    }
    fn create_routine<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("createRoutine", json!([device_id, bot_id, key, body.clone()]))
    }
    fn update_routine<'a>(
        &'a self,
        bot_id: &'a str,
        routine_id: &'a str,
        revision: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("updateRoutine", json!([bot_id, routine_id, revision, body.clone()]))
    }
    fn delete_routine<'a>(
        &'a self,
        bot_id: &'a str,
        routine_id: &'a str,
        revision: &'a str,
    ) -> BoxFut<'a, HostResult<()>> {
        self.unit("deleteRoutine", json!([bot_id, routine_id, revision]))
    }
    fn supports_routines(&self) -> bool {
        self.has("routines")
    }
    fn request_connection<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("requestConnection", json!([device_id, bot_id, key, body.clone()]))
    }
    fn supports_connection_requests(&self) -> bool {
        self.has("connectionRequests")
    }
    fn presets(&self) -> BoxFut<'_, HostResult<Value>> {
        self.call("presets", json!([]))
    }
    fn create_from_preset<'a>(
        &'a self,
        device_id: &'a str,
        key: &'a str,
        body: &'a Value,
        templates: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("createFromPreset", json!([device_id, key, body.clone(), templates]))
    }
    fn supports_presets(&self) -> bool {
        self.has("presets")
    }
    fn supports_templates(&self) -> bool {
        self.has("templates")
    }
    fn templates(&self) -> BoxFut<'_, HostResult<Value>> {
        self.call("templates", json!([]))
    }
    fn introduce_created(&self, bot_id: &str) {
        self.calls.lock().unwrap().push(("introduceCreated".to_owned(), json!([bot_id])));
    }
    fn supports_older_entries(&self) -> bool {
        self.has("olderEntries")
    }
    fn older_entries<'a>(
        &'a self,
        bot_id: &'a str,
        before: &'a str,
        limit: Option<u32>,
        audience: BotSessionAudience,
    ) -> BoxFut<'a, HostResult<Value>> {
        let limit = limit.map_or(Value::Null, Value::from);
        self.call("olderEntries", json!([bot_id, before, limit, flags(&audience)]))
    }
    fn supports_activity(&self) -> bool {
        self.has("activity")
    }
    fn supports_withdraw_queued(&self) -> bool {
        self.has("withdrawQueued")
    }
    fn withdraw_queued<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        submission_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("withdrawQueued", json!([device_id, bot_id, submission_id, key, body.clone()]))
    }
    fn supports_images(&self) -> bool {
        self.has("images")
    }
    fn shared_image<'a>(&'a self, bot_id: &'a str, entry_id: &'a str) -> BoxFut<'a, HostResult<BotImageContent>> {
        self.image("sharedImage", json!([bot_id, entry_id]))
    }
    fn supports_attachments(&self) -> bool {
        self.has("attachments")
    }
    fn upload_attachment<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("uploadAttachment", json!([device_id, bot_id, body.clone()]))
    }
    fn remove_attachment<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        attachment_id: &'a str,
    ) -> BoxFut<'a, HostResult<()>> {
        self.unit("removeAttachment", json!([device_id, bot_id, attachment_id]))
    }
    fn supports_handoffs(&self) -> bool {
        self.has("handoffs")
    }
    fn answer_handoff<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("answerHandoff", json!([device_id, bot_id, wait_id, key, body.clone()]))
    }
    fn open_handoff_on_mac<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("openHandoffOnMac", json!([device_id, bot_id, wait_id, key, body.clone()]))
    }
    fn pause<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("pause", json!([device_id, bot_id, key, body.clone()]))
    }
    fn unpause<'a>(&'a self, device_id: &'a str, bot_id: &'a str, key: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("unpause", json!([device_id, bot_id, key]))
    }
    fn supports_access_requests(&self) -> bool {
        self.has("accessRequests")
    }
    fn answer_access_request<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        wait_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("answerAccessRequest", json!([device_id, bot_id, wait_id, key, body.clone()]))
    }
    fn supports_plans(&self) -> bool {
        self.has("plans")
    }
    fn respond_plan<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        plan_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("respondPlan", json!([device_id, bot_id, plan_id, key, body.clone()]))
    }
    fn supports_issues(&self) -> bool {
        self.has("issues")
    }
    fn act_issue<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        issue_id: &'a str,
        key: &'a str,
        body: &'a Value,
        access_requests: bool,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("actIssue", json!([device_id, bot_id, issue_id, key, body.clone(), access_requests]))
    }
    fn open_issue_count<'a>(&'a self, bot_id: &'a str, access_requests: bool) -> Option<BoxFut<'a, HostResult<u64>>> {
        self.has("issueCount").then(|| {
            let count = self.call("openIssueCount", json!([bot_id, access_requests]));
            Box::pin(async move { Ok(count.await?.as_f64().unwrap_or_default() as u64) }) as BoxFut<'a, HostResult<u64>>
        })
    }
    fn supports_memory(&self) -> bool {
        self.has("memory")
    }
    fn memory<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("memory", json!([bot_id]))
    }
    fn edit_memory<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("editMemory", json!([device_id, bot_id, key, body.clone()]))
    }
    fn supports_proactive(&self) -> bool {
        self.has("proactive")
    }
    fn respond_routine_proposal<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        proposal_id: &'a str,
        key: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("respondRoutineProposal", json!([device_id, bot_id, proposal_id, key, body.clone()]))
    }
    fn routine_suggestions<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("routineSuggestions", json!([bot_id]))
    }
    fn routine_notification_feed<'a>(
        &'a self,
        since: Option<&'a str>,
        audience: BotNotificationAudience,
    ) -> BoxFut<'a, HostResult<Value>> {
        let shown = json!({
            "issues": audience.issues, "accessRequests": audience.access_requests,
            "messaging": audience.messaging, "peers": audience.peers,
        });
        self.call("routineNotificationFeed", json!([since.map_or(Value::Null, Value::from), shown]))
    }
    fn supports_settings_changes(&self) -> bool {
        self.has("settingsChanges")
    }
    fn respond_settings_change<'a>(
        &'a self,
        bot_id: &'a str,
        change_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("respondSettingsChange", json!([bot_id, change_id, body.clone()]))
    }
    fn supports_suggestions(&self) -> bool {
        self.has("suggestions")
    }
    fn respond_skill_proposal<'a>(
        &'a self,
        bot_id: &'a str,
        proposal_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("respondSkillProposal", json!([bot_id, proposal_id, body.clone()]))
    }
    fn respond_lesson<'a>(
        &'a self,
        bot_id: &'a str,
        lesson_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("respondLesson", json!([bot_id, lesson_id, body.clone()]))
    }
    fn remove_lesson<'a>(
        &'a self,
        bot_id: &'a str,
        lesson_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("removeLesson", json!([bot_id, lesson_id, body.clone()]))
    }
    fn undo_learning<'a>(
        &'a self,
        bot_id: &'a str,
        receipt_id: &'a str,
        body: &'a Value,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("undoLearning", json!([bot_id, receipt_id, body.clone()]))
    }
}

impl RemoteBotAllowedHost for Port {
    fn list<'a>(
        &'a self,
        device_id: &'a str,
        bot_id: &'a str,
        cursor: Option<&'a str>,
    ) -> BoxFut<'a, HostResult<Value>> {
        self.call("allowedList", json!([device_id, bot_id, cursor.map_or(Value::Null, Value::from)]))
    }
    fn remove<'a>(&'a self, device_id: &'a str, bot_id: &'a str, entry_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("allowedRemove", json!([device_id, bot_id, entry_id]))
    }
}

impl RemoteSpendingHost for Port {
    fn chat<'a>(&'a self, chat_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("spendingChat", json!([chat_id]))
    }
    fn allow_more_chat<'a>(&'a self, chat_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("allowMoreChat", json!([chat_id, revision]))
    }
    fn bot<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("spendingBot", json!([bot_id]))
    }
    fn allow_more_bot<'a>(&'a self, bot_id: &'a str, revision: &'a str) -> BoxFut<'a, HostResult<Value>> {
        self.call("allowMoreBot", json!([bot_id, revision]))
    }
    fn supports_bot_list(&self) -> bool {
        self.has("botList")
    }
    fn bots<'a>(&'a self, listed: &'a HashSet<String>) -> BoxFut<'a, HostResult<Value>> {
        let listed: BTreeSet<String> = listed.iter().cloned().collect();
        self.call("spendingBots", Value::Array(listed.into_iter().map(Value::from).collect()))
    }
}
