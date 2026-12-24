//! The Bot, spending and webhook-link routes of `createAidenRemoteRequestHandler`
//! (`main/services/aiden-remote-router.ts`).
//!
//! [`Router::bot_routes`] matches the path exactly as the TypeScript patterns do and keeps each
//! route's order of checks: the query, the bounded body, the credential and its grants, the
//! wired service, the request headers, then the call. A body is read before the credential on
//! every write that takes one, so a stalled upload never holds the revocation drain.
//!
//! A read that waits on a service authenticates again before it answers, and a failed recheck
//! withholds the answer.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::routes::RouteLabel;
use aiden_remote_proto::{Capability, ErrorCode};

use super::handoffs::{BotHandoffAudience, project_bot_detail_for_audience, project_bot_summary_for_audience};
use super::issues::project_bot_summary_issues_for_audience;
use super::open_work::{
    project_remote_bot_open_work, project_remote_bot_open_work_result, remote_bot_open_work_mutation_visible,
};
use super::shared_parse::{self, Invalid, connector_fields, is_bot_id};
use super::webhooks::{
    BOT_ROUTINE_WEBHOOK_MAX_BYTES, BotRoutineWebhookCall, TASK_TRIGGER_WEBHOOK_MAX_BYTES, TaskTriggerAdmission,
    TaskTriggerDelivery,
};
use super::{
    BotNotificationAudience, BotSessionAudience, BotWatchError, BotWatchErrorCode, BotWatchResult, RemoteBotPeersHost,
    RemoteBotRequestLifetime, RemoteBotRoutineModelsHost, RemoteBotSessionHost, RemoteBotsHost,
};
use crate::chats::{AttachmentContent, ChatAccess};
use crate::devices::{self, Credentials, Device, Devices, capability_denied};
use crate::http::{
    self, Reply, ReplyBody, endpoint_unavailable, idempotency_key, invalid, is_safe_id, require_no_query,
    single_raw_query_value, url_search_params,
};
use crate::router::{
    Ctx, Request, Router, attachment_reply, header_value, read_attachment_upload_body, read_json_body,
    require_chat_access, required_header, strict_query_params,
};

/// `MAX_FILE_REQUEST_BODY_BYTES`.
const MAX_FILE_REQUEST_BODY_BYTES: usize = 6 * 1024 * 1024;

/// The projection grants a held session read must still have when it answers.
const SESSION_PROJECTION_GRANTS: [Capability; 15] = [
    Capability::BotCards,
    Capability::BotActivity,
    Capability::BotHandoffs,
    Capability::BotHandoffNotes,
    Capability::BotHandoffOnMac,
    Capability::BotImages,
    Capability::BotIssues,
    Capability::BotAccessRequests,
    Capability::BotPlans,
    Capability::BotAllowed,
    Capability::ApprovalCards,
    Capability::ApprovalPlainWords,
    Capability::BotSettingsChanges,
    Capability::BotSuggestions,
    Capability::BotMemoryText,
];

type Routed = HostResult<Option<Reply>>;

fn denied(message: &str) -> HostError {
    HostError::service(ErrorCode::CapabilityDenied, message, 403)
}

fn not_found(message: &str) -> HostError {
    HostError::service(ErrorCode::NotFound, message, 404)
}

/// A host answered outside its contract: the caller sees a generic internal error.
fn broken(_: Invalid) -> HostError {
    HostError::msg("A Bot service answered outside its contract.")
}

fn identity_mismatch() -> HostError {
    HostError::msg("A Bot service answered for another record.")
}

/// A committed change whose device lost its authority before the answer.
fn change_in_flight() -> HostError {
    HostError::service(
        ErrorCode::IdempotencyInFlight,
        "The change may have completed. Retry the saved request when connected.",
        409,
    )
}

/// `requireDeviceCapabilities(device, capabilities)`.
fn require(device: &Device, capabilities: &[Capability]) -> HostResult<()> {
    if capabilities.iter().all(|capability| device.has(*capability)) { Ok(()) } else { Err(capability_denied()) }
}

/// `requireRetainedBotProjectionGrants(previous, current, projections)`.
fn require_retained(previous: &Device, current: &Device, projections: &[Capability]) -> HostResult<()> {
    if projections.iter().all(|capability| !previous.has(*capability) || current.has(*capability)) {
        Ok(())
    } else {
        Err(capability_denied())
    }
}

fn require_bot_device(device: &Device) -> HostResult<()> {
    if device.accepts_bot { Ok(()) } else { Err(denied("Negotiate Bot capabilities first.")) }
}

/// `requireEmptyJsonObject(body)`.
fn require_empty_json_object(body: &Value) -> HostResult<()> {
    if body.as_object().is_some_and(Object::is_empty) {
        Ok(())
    } else {
        Err(invalid("This request takes an empty JSON object."))
    }
}

/// `[A-Za-z0-9-]{1,64}`: a wait, plan or proposal id.
fn is_wait_id(value: &str) -> bool {
    (1..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_url_safe(value: &str) -> bool {
    value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// `<prefix>[A-Za-z0-9_-]{43}`.
fn is_handle(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|tail| tail.len() == 43 && is_url_safe(tail))
}

/// `avatar_revision_[0-9a-f]{32}`.
fn is_avatar_revision(value: &str) -> bool {
    value
        .strip_prefix("avatar_revision_")
        .is_some_and(|tail| tail.len() == 32 && tail.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn key_of(request: &Request) -> HostResult<String> {
    idempotency_key(header_value(request, "idempotency-key"))
}

fn revision_of(request: &Request) -> HostResult<String> {
    required_header(request, "if-match")
}

/// A status with one header and no body.
fn bare_reply(status: u16, name: &str, value: &str) -> Reply {
    Reply { status, headers: vec![(name.to_owned(), value.to_owned())], body: ReplyBody::Empty }
}

fn webhook_reply(status: u16) -> Reply {
    bare_reply(status, "cache-control", "no-store")
}

/// `readRawBody(request, maximum)`: the bytes, or `None` once they pass `maximum`.
async fn read_raw_body(request: &mut Request, maximum: usize) -> HostResult<Option<Vec<u8>>> {
    if let Some(declared) = header_value(request, "content-length")
        && (declared.is_empty()
            || !declared.bytes().all(|b| b.is_ascii_digit())
            || declared.parse::<f64>().map_or(true, |length| length > maximum as f64))
    {
        return Ok(None);
    }
    match request.body.read(maximum).await {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.code() == Some(ErrorCode::PayloadTooLarge) => Ok(None),
        Err(error) => Err(error),
    }
}

/// `botSessionPageQuery(query)`.
fn session_page_query(query: &str) -> HostResult<(String, Option<u32>)> {
    let refused = || invalid("The session page query is invalid.");
    let (mut before, mut limit) = (None, None);
    for component in query.split('&').filter(|_| !query.is_empty()) {
        let (name, value) = component.split_once('=').unwrap_or((component, ""));
        match name {
            "before" if before.is_none() && is_safe_id(value) => before = Some(value.to_owned()),
            "limit"
                if limit.is_none()
                    && (1..=3).contains(&value.len())
                    && !value.starts_with('0')
                    && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                let parsed: u32 = value.parse().map_err(|_| refused())?;
                if parsed as usize > aiden_remote_proto::bot::BOT_SESSION_MAX_ENTRIES {
                    return Err(refused());
                }
                limit = Some(parsed);
            }
            _ => return Err(refused()),
        }
    }
    Ok((before.ok_or_else(refused)?, limit))
}

/// `botConversationsQuery(query)`.
fn conversations_query(query: &str) -> HostResult<Value> {
    let message = "The Bot inbox query is invalid.";
    let mut value = Object::new();
    for (name, text) in strict_query_params(query, &["cursor", "query", "botId", "limit"], message)? {
        if name == "limit" {
            let limit = text.parse::<u32>().ok().filter(|n| (1..=50).contains(n) && n.to_string() == text);
            value.insert(name, Value::from(f64::from(limit.ok_or_else(|| invalid(message))?)));
        } else {
            value.insert(name, text.into());
        }
    }
    aiden_remote_proto::bot::parse_bot_conversation_query(&Value::Object(value)).map_err(|_| invalid(message))
}

/// `callBotWatch(operation)`.
fn watch_result(result: BotWatchResult) -> HostResult<Value> {
    result.map_err(|error| match error {
        BotWatchError::Host(error) => error,
        BotWatchError::Watch { code, message, current_revision } => {
            let (code, status) = match code {
                BotWatchErrorCode::NotFound => (ErrorCode::NotFound, 404),
                BotWatchErrorCode::InvalidRequest => (ErrorCode::InvalidRequest, 400),
                BotWatchErrorCode::Unavailable => (ErrorCode::CapabilityDenied, 403),
                BotWatchErrorCode::RevisionConflict => (ErrorCode::RevisionConflict, 409),
                BotWatchErrorCode::IdempotencyConflict => (ErrorCode::IdempotencyConflict, 409),
                BotWatchErrorCode::IdempotencyCapacity => (ErrorCode::IdempotencyCapacity, 429),
            };
            let mut error = ServiceError::new(code, message, status);
            if status == 429 {
                error = error.retryable();
            }
            if let Some(revision) = current_revision {
                error = error.detail("currentRevision", revision);
            }
            error.into()
        }
    })
}

fn watch_fields(body: &Value, allowed: &[&str]) -> HostResult<Object> {
    connector_fields(body, allowed).map_err(|_| invalid("Invalid connector watch request."))
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn is_ok(result: &Value) -> bool {
    result.get("ok").and_then(Value::as_bool) == Some(true)
}

/// The `{ signal, assertCurrent }` a long Bot operation rechecks before it commits.
struct RequestLifetime {
    devices: Arc<dyn Devices>,
    protocol_version: Option<String>,
    authorization: Option<String>,
    device_id: String,
    primary: Capability,
    required: Vec<Capability>,
    refusal: &'static str,
    /// Bot messaging must still be ready on this computer.
    peers: Option<Arc<dyn RemoteBotPeersHost>>,
    aborted: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    abort: Option<tokio::sync::watch::Receiver<bool>>,
}

impl RequestLifetime {
    fn connected(&self) -> HostResult<()> {
        if self.is_aborted() { Err(HostError::msg("The caller disconnected.")) } else { Ok(()) }
    }
}

impl RemoteBotRequestLifetime for RequestLifetime {
    fn assert_current(&self) -> BoxFut<'_, HostResult<()>> {
        Box::pin(async move {
            self.connected()?;
            self.devices.acquire(&self.device_id, false)?;
            let credentials = Credentials {
                protocol_version: self.protocol_version.as_deref(),
                authorization: self.authorization.as_deref(),
            };
            let current = devices::authenticate(self.devices.as_ref(), &credentials, &[self.primary]).await?;
            if current.id != self.device_id
                || !current.accepts_bot
                || self.peers.as_ref().is_some_and(|peers| !peers.is_ready())
            {
                return Err(denied(self.refusal));
            }
            require(&current, &self.required)?;
            self.devices.acquire(&self.device_id, false)?;
            self.connected()
        })
    }

    fn is_aborted(&self) -> bool {
        self.aborted.as_ref().is_some_and(|aborted| aborted())
    }

    fn closed(&self) -> BoxFut<'static, ()> {
        let Some(mut abort) = self.abort.clone() else { return Box::pin(std::future::pending()) };
        Box::pin(async move {
            // A dropped sender means the request ended some other way, not a disconnect.
            if abort.wait_for(|closed| *closed).await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }
}

impl Router {
    fn bot_registry(&self) -> HostResult<&Arc<dyn RemoteBotsHost>> {
        self.extensions().bots.bots.as_ref().ok_or_else(endpoint_unavailable)
    }

    /// `botSessionsOrNotFound(dependencies)`.
    fn bot_sessions(&self) -> HostResult<&Arc<dyn RemoteBotSessionHost>> {
        self.extensions().bots.sessions.as_ref().ok_or_else(endpoint_unavailable)
    }

    /// The session service where `wired` holds, or `not_found`.
    fn bot_sessions_with(
        &self,
        wired: impl Fn(&dyn RemoteBotSessionHost) -> bool,
    ) -> HostResult<&Arc<dyn RemoteBotSessionHost>> {
        self.bot_sessions().ok().filter(|sessions| wired(sessions.as_ref())).ok_or_else(endpoint_unavailable)
    }

    /// Whether `device` holds `capability` while its session surface is wired.
    fn holds_session(
        &self,
        device: &Device,
        capability: Capability,
        wired: impl Fn(&dyn RemoteBotSessionHost) -> bool,
    ) -> bool {
        device.has(capability) && self.extensions().bots.sessions.as_ref().is_some_and(|s| wired(s.as_ref()))
    }

    /// `botActivityWired`.
    pub(crate) fn bot_activity_wired(&self) -> bool {
        let bots = &self.extensions().bots;
        bots.sessions.as_ref().is_some_and(|sessions| sessions.supports_activity())
            && bots.bots.as_ref().is_some_and(|bots| bots.supports_chat_activity())
    }

    /// `botPeersWired`.
    pub(crate) fn bot_peers_wired(&self) -> bool {
        self.extensions().bots.peers.as_ref().is_some_and(|peers| peers.is_ready())
    }

    fn holds_bot_messaging(&self, device: &Device) -> bool {
        device.has(Capability::BotMessaging)
            && self.extensions().bots.bots.as_ref().is_some_and(|bots| bots.supports_bot_messaging())
    }

    /// `holdsBotHandoffs`.
    pub(crate) fn holds_bot_handoffs(&self, device: &Device) -> bool {
        self.holds_session(device, Capability::BotHandoffs, |s| s.supports_handoffs())
    }

    /// `holdsBotAllowed`.
    pub(crate) fn holds_bot_allowed(&self, device: &Device) -> bool {
        device.has(Capability::BotAllowed) && self.extensions().bots.allowed.is_some()
    }

    fn holds_bot_issues(&self, device: &Device) -> bool {
        self.holds_session(device, Capability::BotIssues, |s| s.supports_issues())
    }

    fn holds_bot_access_requests(&self, device: &Device) -> bool {
        self.holds_session(device, Capability::BotAccessRequests, |s| s.supports_access_requests())
    }

    fn holds_bot_templates(&self, device: &Device) -> bool {
        self.holds_session(device, Capability::BotTemplates, |s| s.supports_templates())
    }

    fn holds_bot_peers(&self, device: &Device) -> bool {
        device.accepts_bot && device.has(Capability::BotPeers) && self.bot_peers_wired()
    }

    fn session_audience(&self, device: &Device) -> BotSessionAudience {
        let handoffs = self.holds_bot_handoffs(device);
        let approval_cards = device.has(Capability::ApprovalCards);
        BotSessionAudience {
            cards: device.has(Capability::BotCards),
            activity: device.has(Capability::BotActivity) && self.bot_activity_wired(),
            handoffs,
            handoff_notes: handoffs && device.has(Capability::BotHandoffNotes),
            handoff_on_mac: handoffs && device.has(Capability::BotHandoffOnMac),
            images: self.holds_session(device, Capability::BotImages, |s| s.supports_images()),
            memory_text: device.has(Capability::BotCards)
                && self.holds_session(device, Capability::BotMemoryText, |_| true),
            issues: self.holds_bot_issues(device),
            access_requests: self.holds_bot_access_requests(device),
            plans: self.holds_session(device, Capability::BotPlans, |s| s.supports_plans()),
            allowed: self.holds_bot_allowed(device),
            peers: self.holds_bot_peers(device),
            approval_cards,
            approval_plain_words: approval_cards && device.has(Capability::ApprovalPlainWords),
            settings_changes: self
                .holds_session(device, Capability::BotSettingsChanges, |s| s.supports_settings_changes()),
            suggestions: self.holds_session(device, Capability::BotSuggestions, |s| s.supports_suggestions()),
        }
    }

    /// Authenticates with `primary` and requires every grant of `extra`.
    async fn bot_device(
        &self,
        request: &Request,
        ctx: &mut Ctx,
        path: &str,
        primary: Capability,
        extra: &[Capability],
    ) -> HostResult<Device> {
        let device = self.authenticate(request, ctx, &[primary], path).await?;
        require(&device, extra)?;
        Ok(device)
    }

    /// `authenticateCredential(request, devices, primary)`: a recheck that takes no lease.
    async fn current_device(&self, request: &Request, primary: Capability) -> HostResult<Device> {
        let credentials = Credentials {
            protocol_version: header_value(request, "aiden-protocol-version"),
            authorization: header_value(request, "authorization"),
        };
        devices::authenticate(self.deps().devices.as_ref(), &credentials, &[primary]).await
    }

    fn lifetime(&self, request: &Request, device: &Device, primary: Capability) -> RequestLifetime {
        RequestLifetime {
            devices: Arc::clone(&self.deps().devices),
            protocol_version: header_value(request, "aiden-protocol-version").map(str::to_owned),
            authorization: header_value(request, "authorization").map(str::to_owned),
            device_id: device.id.clone(),
            primary,
            required: Vec::new(),
            refusal: "Device authorization changed.",
            peers: None,
            aborted: None,
            abort: None,
        }
    }

    /// `issueCountForAudience(summary, device, dependencies)`.
    async fn issue_count_for_audience(&self, summary: Value, device: &Device) -> HostResult<Value> {
        if !self.holds_bot_issues(device) || self.holds_bot_access_requests(device) {
            return Ok(summary);
        }
        let Value::Object(mut summary) = summary else { return Ok(summary) };
        let bot_id = summary.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let Some(count) = self.bot_sessions()?.open_issue_count(&bot_id, false) else {
            return Ok(Value::Object(summary));
        };
        let count = count.await?;
        summary.remove("issueCount");
        if count > 0 {
            summary.insert("issueCount", Value::from(count as f64));
        }
        Ok(Value::Object(summary))
    }

    /// `botSummaryForAudience(summary, device, dependencies)`.
    async fn bot_summary_for_audience(&self, summary: Value, device: &Device) -> HostResult<Value> {
        let summary = self.issue_count_for_audience(summary, device).await?;
        let handoffs = BotHandoffAudience { handoffs: self.holds_bot_handoffs(device) };
        Ok(project_bot_summary_issues_for_audience(
            &project_bot_summary_for_audience(&summary, handoffs),
            self.holds_bot_issues(device),
        ))
    }

    /// `writeBotDetail`: the one place a Bot detail leaves the router.
    async fn bot_detail_reply(
        &self,
        request: &Request,
        status: u16,
        detail: Value,
        device: &Device,
    ) -> HostResult<Reply> {
        let detail = self.issue_count_for_audience(detail, device).await?;
        let handoffs = BotHandoffAudience { handoffs: self.holds_bot_handoffs(device) };
        let mut detail = project_bot_summary_issues_for_audience(
            &project_bot_detail_for_audience(&detail, handoffs),
            self.holds_bot_issues(device),
        );
        if let Some(row) = detail.as_object_mut() {
            // Each field is written last, and only for its holder.
            let activity = row.remove("chatActivity").filter(|_| device.has(Capability::BotActivity));
            let messaging = row.remove("botMessaging").filter(|_| self.holds_bot_messaging(device));
            for (name, value) in [("chatActivity", activity), ("botMessaging", messaging)] {
                if let Some(value) = value {
                    row.insert(name, value);
                }
            }
        }
        self.json(request, status, &detail)
    }

    /// `withBotNeedsYou` then `withBotRecency`: each signal only for its holders, and a failed
    /// read leaves the list as it was.
    async fn with_bot_signals(&self, mut summaries: Vec<Value>, device: &Device) -> Vec<Value> {
        for summary in &mut summaries {
            if let Some(row) = summary.as_object_mut() {
                for field in ["needsYou", "lastActiveAt", "lastTurnEnd"] {
                    row.remove(field);
                }
            }
        }
        let ids: Vec<String> =
            summaries.iter().filter_map(|summary| text_of(summary, "id").map(str::to_owned)).collect();
        if ids.is_empty() {
            return summaries;
        }
        let bots = &self.extensions().bots;
        let waiting = match &bots.needs_you {
            Some(needs_you) if device.has(Capability::BotNeedsYou) => needs_you(ids.clone()).await.unwrap_or_default(),
            _ => HashSet::new(),
        };
        let recency = match &bots.recency {
            Some(recency) if device.has(Capability::BotLastActive) => recency(ids).await.unwrap_or_default(),
            _ => std::collections::HashMap::new(),
        };
        for summary in &mut summaries {
            let Some(row) = summary.as_object_mut() else { continue };
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
            if waiting.contains(&id) {
                row.insert("needsYou", true.into());
            }
            let Some(entry) = recency.get(&id) else { continue };
            let at = entry.last_active_at.filter(|at| at.is_finite() && *at > 0.0 && *at <= 8.64e15);
            #[allow(clippy::cast_possible_truncation)]
            if let Some(at) = at.and_then(|at| aiden_remote_proto::time::iso_millis(at as i64)) {
                row.insert("lastActiveAt", at.into());
            }
            if let Some(end) = &entry.last_turn_end {
                row.insert("lastTurnEnd", end.clone());
            }
        }
        summaries
    }

    /// Answers a Bot, spending or webhook-link route; `None` when `path` is not one, or not with
    /// this method.
    pub(crate) async fn bot_routes(&self, request: &mut Request, ctx: &mut Ctx, path: &str, query: &str) -> Routed {
        let parts: Vec<&str> = path.strip_prefix('/').unwrap_or_default().split('/').collect();
        match parts.as_slice() {
            ["hooks", "bot-routines", token] if (20..=100).contains(&token.len()) && is_url_safe(token) => {
                ctx.route = RouteLabel::BotRoutineWebhook;
                self.bot_routine_webhook(request, token, query).await.map(Some)
            }
            ["hooks", "tasks", token] if (20..=100).contains(&token.len()) && is_url_safe(token) => {
                ctx.route = RouteLabel::TaskTriggerWebhook;
                self.task_trigger_webhook(request, token, query).await.map(Some)
            }
            ["bot-conversations", rest @ ..] => self.bot_conversation_routes(request, ctx, path, query, rest).await,
            ["spending", "bots"] if request.method == "GET" => {
                self.spending_by_bot(request, ctx, path, query).await.map(Some)
            }
            ["chats", chat_id, "spending", rest @ ..] if is_safe_id(chat_id) => {
                self.chat_spending(request, ctx, path, query, chat_id, rest).await
            }
            ["bots"] | ["bot-capabilities" | "bot-presets"] => self.bot_collection(request, ctx, path, query).await,
            ["bots", name]
                if matches!(
                    (*name, request.method.as_str()),
                    ("messaging", "PUT") | ("from-preset", "POST") | ("routine-notifications", "GET")
                ) =>
            {
                self.bot_collection(request, ctx, path, query).await
            }
            ["bots", bot_id, rest @ ..] if is_bot_id(bot_id) => {
                self.bot_item(request, ctx, path, query, bot_id, rest).await
            }
            _ => Ok(None),
        }
    }

    /// `POST /hooks/bot-routines/:token`. No body says whether a link exists.
    async fn bot_routine_webhook(&self, request: &mut Request, token: &str, query: &str) -> HostResult<Reply> {
        let Some(webhook) = self.extensions().bots.routine_webhook.clone() else { return Ok(webhook_reply(404)) };
        if request.method != "POST" {
            return Ok(bare_reply(405, "allow", "POST"));
        }
        require_no_query(query)?;
        let Some(body) = read_raw_body(request, BOT_ROUTINE_WEBHOOK_MAX_BYTES).await? else {
            return Ok(webhook_reply(413));
        };
        let content_type = header_value(request, "content-type").map(str::to_owned);
        let call = BotRoutineWebhookCall { token: token.to_owned(), content_type, body };
        Ok(webhook_reply(webhook.call(call).await))
    }

    /// `POST /hooks/tasks/:token`: an unknown link, too many calls or the wrong type is answered
    /// before any body is read.
    async fn task_trigger_webhook(&self, request: &mut Request, token: &str, query: &str) -> HostResult<Reply> {
        let Some(webhook) = self.extensions().bots.task_webhook.clone() else { return Ok(webhook_reply(404)) };
        if request.method != "POST" {
            return Ok(bare_reply(405, "allow", "POST"));
        }
        require_no_query(query)?;
        let content_type = header_value(request, "content-type").filter(|v| !v.is_empty()).map(str::to_owned);
        let (admission, signature_header) = match webhook.admit(token, content_type.as_deref()).await {
            TaskTriggerAdmission::Refused(status) => return Ok(webhook_reply(status)),
            TaskTriggerAdmission::Admitted { admission, signature_header } => (admission, signature_header),
        };
        let Some(body) = read_raw_body(request, TASK_TRIGGER_WEBHOOK_MAX_BYTES).await? else {
            return Ok(webhook_reply(webhook.too_large(token, admission.as_deref()).await));
        };
        let signature = signature_header.and_then(|name| header_value(request, &name).map(str::to_owned));
        let delivery = TaskTriggerDelivery { token: token.to_owned(), admission, content_type, signature, body };
        Ok(webhook_reply(webhook.deliver(delivery).await))
    }

    /// `/bot-conversations` and a Bot conversation's files.
    async fn bot_conversation_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        rest: &[&str],
    ) -> Routed {
        let method = request.method.clone();
        match (method.as_str(), rest) {
            ("GET", []) => {
                ctx.route = RouteLabel::BotConversations;
                let device = self.bot_device(request, ctx, path, Capability::BotRead, &[Capability::ChatRead]).await?;
                let bots = self.bot_registry()?;
                if !bots.supports_conversations() {
                    return Err(endpoint_unavailable());
                }
                let page = bots.list_conversations(&device.id, &conversations_query(query)?).await?;
                self.json(request, 200, &page).map(Some)
            }
            ("GET", [chat_id, "files", file @ ..])
                if is_safe_id(chat_id) && (file.is_empty() || matches!(file, [id] if is_handle(id, "file_"))) =>
            {
                require_no_query(query)?;
                ctx.route = if file.is_empty() { RouteLabel::BotFiles } else { RouteLabel::BotFile };
                let device = self.bot_device(request, ctx, path, Capability::FilesRead, &[Capability::BotRead]).await?;
                let files = self.extensions().bots.files.as_ref().ok_or_else(endpoint_unavailable)?;
                let answer = match file {
                    [file_id] => files.read(&device.id, chat_id, file_id).await?,
                    _ => files.list(&device.id, chat_id).await?,
                };
                // Bot authority is the owner's, so it does not end with this device. Cross the
                // revocation fence again before publishing.
                self.deps().devices.acquire(&device.id, false)?;
                self.json(request, 200, &answer).map(Some)
            }
            ("PUT", [chat_id, "files", file_id]) if is_safe_id(chat_id) && is_handle(file_id, "file_") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotFile;
                let body = read_json_body(request, MAX_FILE_REQUEST_BODY_BYTES).await?;
                let grants = [Capability::BotRead, Capability::BotWrite];
                let device = self.bot_device(request, ctx, path, Capability::FilesWrite, &grants).await?;
                let files = self.extensions().bots.files.as_ref().ok_or_else(endpoint_unavailable)?;
                let saved = files.write(&device.id, chat_id, file_id, &body).await?;
                self.json(request, 200, &saved).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// `GET /spending/bots`: only the Bots this device may list.
    async fn spending_by_bot(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
    ) -> HostResult<Reply> {
        ctx.route = RouteLabel::SpendingBots;
        let params = url_search_params(query);
        if params.len() > 1 || params.iter().any(|(name, value)| name != "period" || value != "current") {
            return Err(invalid("Only the current spending period can be listed."));
        }
        self.bot_device(request, ctx, path, Capability::BotRead, &[]).await?;
        let spending = self.extensions().bots.spending.as_ref().filter(|s| s.supports_bot_list());
        let (Some(spending), Ok(bots)) = (spending, self.bot_registry()) else { return Err(endpoint_unavailable()) };
        let list = bots.list().await?;
        let listed: HashSet<String> = list
            .get("bots")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|bot| text_of(bot, "id").map(str::to_owned))
            .collect();
        self.json(request, 200, &spending.bots(&listed).await?)
    }

    /// `/chats/:chatId/spending` and its Allow more.
    async fn chat_spending(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        chat_id: &str,
        rest: &[&str],
    ) -> Routed {
        let allow_more = match (request.method.as_str(), rest) {
            ("GET", []) => false,
            ("POST", ["allow-more"]) => true,
            _ => return Ok(None),
        };
        require_no_query(query)?;
        ctx.route = RouteLabel::ChatSpending;
        if allow_more {
            require_empty_json_object(&read_json_body(request, 64).await?)?;
        }
        let grant = if allow_more { Capability::ChatWrite } else { Capability::ChatRead };
        let device = self.bot_device(request, ctx, path, grant, &[]).await?;
        let (Some(spending), Some(chats)) = (&self.extensions().bots.spending, &self.deps().chats) else {
            return Err(endpoint_unavailable());
        };
        let access = if allow_more { ChatAccess::Write } else { ChatAccess::Read };
        require_chat_access(chats, &device, chat_id, access, "chat").await?;
        let answer = if allow_more {
            spending.allow_more_chat(chat_id, &revision_of(request)?).await?
        } else {
            spending.chat(chat_id).await?
        };
        self.json(request, 200, &answer).map(Some)
    }

    /// The routes over all Bots.
    #[allow(clippy::too_many_lines)]
    async fn bot_collection(&self, request: &mut Request, ctx: &mut Ctx, path: &str, query: &str) -> Routed {
        let method = request.method.clone();
        match (method.as_str(), path) {
            ("PUT", "/bots/messaging") => {
                ctx.route = RouteLabel::BotMessaging;
                require_no_query(query)?;
                self.bot_device(request, ctx, path, Capability::BotWrite, &[Capability::BotMessaging]).await?;
                let bots = self.bot_registry()?;
                if !bots.supports_bot_messaging() {
                    return Err(endpoint_unavailable());
                }
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let enabled = aiden_remote_proto::bot::parse_bot_messaging_settings(&body)
                    .map_err(|_| invalid("The Bot messaging settings are invalid."))?;
                let saved = bots.update_messaging(&aiden_json::json!({ "enabled": enabled })).await?;
                self.json(request, 200, &saved).map(Some)
            }
            ("GET", "/bots") => {
                ctx.route = RouteLabel::Bots;
                let device = self.bot_device(request, ctx, path, Capability::BotRead, &[]).await?;
                let bots = self.bot_registry()?;
                require_no_query(query)?;
                let Value::Object(mut list) = bots.list().await? else { return Err(identity_mismatch()) };
                let messaging = list.remove("messaging").filter(|_| self.holds_bot_messaging(&device));
                let mut summaries = Vec::new();
                for summary in list.get("bots").and_then(Value::as_array).into_iter().flatten() {
                    summaries.push(self.bot_summary_for_audience(summary.clone(), &device).await?);
                }
                list.insert("bots", Value::Array(self.with_bot_signals(summaries, &device).await));
                if let Some(messaging) = messaging {
                    list.insert("messaging", messaging);
                }
                self.json(request, 200, &Value::Object(list)).map(Some)
            }
            ("POST", "/bots") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Bots;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, Capability::BotWrite, &[Capability::BotRead]).await?;
                let bots = self.bot_registry()?;
                let key = key_of(request)?;
                // Revision 61 one-field create: only a `bot:templates` holder may leave out
                // `purpose` or `instructions`.
                let omits = |field: &str| body.as_object().is_some_and(|row| !row.contains_key(field));
                let omits_instructions = omits("instructions");
                if (omits("purpose") || omits_instructions) && !self.holds_bot_templates(&device) {
                    return Err(invalid("A Bot needs a purpose and instructions."));
                }
                let created = bots.create(&device.id, &key, &body).await?;
                if omits_instructions && let Some(bot_id) = text_of(&created, "id") {
                    self.bot_sessions()?.introduce_created(bot_id);
                }
                self.bot_detail_reply(request, 201, created, &device).await.map(Some)
            }
            ("GET", "/bot-capabilities") => {
                let message = "The Bot capability catalog query is invalid.";
                let bot_id = single_raw_query_value(query, "botId", message)?;
                if bot_id.as_deref().is_some_and(|id| !is_bot_id(id)) {
                    return Err(invalid(message));
                }
                ctx.route = RouteLabel::BotCapabilities;
                let device = self.bot_device(request, ctx, path, Capability::BotRead, &[]).await?;
                let catalog = self.bot_registry()?.capability_catalog(&device.id, bot_id.as_deref()).await?;
                self.json(request, 200, &catalog).map(Some)
            }
            ("GET", "/bot-presets") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotPresets;
                let device = self.bot_device(request, ctx, path, Capability::BotRead, &[]).await?;
                let sessions = self.bot_sessions()?;
                let presets = if self.holds_bot_templates(&device) {
                    sessions.templates().await?
                } else {
                    sessions.presets().await?
                };
                self.json(request, 200, &presets).map(Some)
            }
            ("POST", "/bots/from-preset") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Bots;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, Capability::BotWrite, &[Capability::BotRead]).await?;
                let key = key_of(request)?;
                let templates = self.holds_bot_templates(&device);
                let result = self.bot_sessions()?.create_from_preset(&device.id, &key, &body, templates).await?;
                let Value::Object(mut result) = result else { return Err(identity_mismatch()) };
                let bot = result.get("bot").cloned().ok_or_else(identity_mismatch)?;
                result.insert("bot", self.bot_summary_for_audience(bot, &device).await?);
                let created = result.get("created").and_then(Value::as_bool) == Some(true);
                self.json(request, if created { 201 } else { 200 }, &Value::Object(result)).map(Some)
            }
            ("GET", "/bots/routine-notifications") => {
                self.routine_notifications(request, ctx, path, query).await.map(Some)
            }
            _ => Ok(None),
        }
    }

    /// `GET /bots/routine-notifications?since=…`.
    async fn routine_notifications(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
    ) -> HostResult<Reply> {
        ctx.route = RouteLabel::BotRoutineNotifications;
        // Previews quote the Bot's replies: reading them is a chat read.
        let device = self.bot_device(request, ctx, path, Capability::BotRead, &[Capability::ChatRead]).await?;
        let params = url_search_params(query);
        if params.len() > 1 || params.iter().any(|(name, _)| name != "since") {
            return Err(invalid("Only the since query is accepted."));
        }
        let audience = BotNotificationAudience {
            issues: self.holds_bot_issues(&device),
            access_requests: self.holds_bot_access_requests(&device),
            messaging: self.holds_bot_messaging(&device),
            peers: self.holds_bot_peers(&device),
        };
        let since = params.first().map(|(_, value)| value.as_str());
        let mut feed = self
            .bot_sessions_with(|sessions| sessions.supports_proactive())?
            .routine_notification_feed(since, audience)
            .await?;
        let current = self.current_device(request, Capability::BotRead).await?;
        require(&current, &[Capability::ChatRead])?;
        if current.id != device.id {
            return Err(denied("Device authorization changed."));
        }
        let grants = [Capability::BotIssues, Capability::BotAccessRequests, Capability::BotMessaging];
        require_retained(&device, &current, &grants)?;
        if !self.holds_bot_peers(&current)
            && let Some(entries) =
                feed.as_object_mut().and_then(|feed| feed.get_mut("notifications")).and_then(Value::as_array_mut)
        {
            entries.retain(|entry| text_of(entry, "kind") != Some("peer"));
        }
        self.json(request, 200, &feed)
    }

    /// The routes below one Bot.
    async fn bot_item(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        match rest {
            [] | ["chats" | "capabilities"] | ["avatar", ..] => {
                self.bot_registry_routes(request, ctx, path, query, bot_id, rest).await
            }
            ["session", ..] => self.bot_session_routes(request, ctx, path, query, bot_id, rest).await,
            ["allowed" | "spending", ..] => self.bot_limits_routes(request, ctx, path, query, bot_id, rest).await,
            ["routine-models", ..] | ["routine-resume-status"] => {
                self.bot_routine_model_routes(request, ctx, path, query, bot_id, rest).await
            }
            ["peers" | "peer-exchanges", ..] => self.bot_peer_routes(request, ctx, path, query, bot_id, rest).await,
            ["open-work", ..] => self.bot_open_work_routes(request, ctx, path, query, bot_id, rest).await,
            ["watches", ..] => self.bot_watch_routes(request, ctx, path, query, bot_id, rest).await,
            ["routines" | "connection-requests" | "memory" | "routine-proposals" | "routine-suggestions", ..] => {
                self.bot_routine_routes(request, ctx, path, query, bot_id, rest).await
            }
            ["settings-changes" | "skill-proposals" | "lessons" | "learning", ..] => {
                self.bot_card_routes(request, ctx, path, query, bot_id, rest).await
            }
            _ => self.bot_turn_routes(request, ctx, path, query, bot_id, rest).await,
        }
    }

    /// One Bot's record, access, chats and photo.
    #[allow(clippy::too_many_lines)]
    async fn bot_registry_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        let (read, write) = (Capability::BotRead, Capability::BotWrite);
        let method = request.method.clone();
        match (method.as_str(), rest) {
            ("GET", ["avatar", revision]) if is_avatar_revision(revision) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotAvatar;
                self.bot_device(request, ctx, path, read, &[]).await?;
                let bots = self.bot_registry()?;
                if !bots.supports_avatars() {
                    return Err(endpoint_unavailable());
                }
                let image = bots.avatar_content(bot_id, revision).await?;
                Ok(Some(image_reply(image)))
            }
            ("PUT", ["avatar"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotAvatar;
                let body = read_json_body(request, MAX_FILE_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let bots = self.bot_registry()?;
                if !bots.supports_avatars() {
                    return Err(endpoint_unavailable());
                }
                let (revision, key) = (revision_of(request)?, key_of(request)?);
                // The avatar asset's metadata, not a Bot detail.
                let asset = bots.put_avatar(&device.id, bot_id, &revision, &key, &body).await?;
                self.json(request, 200, &asset).map(Some)
            }
            ("DELETE", ["avatar"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotAvatar;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let bots = self.bot_registry()?;
                if !bots.supports_avatars() {
                    return Err(endpoint_unavailable());
                }
                let detail = bots.delete_avatar(bot_id, &revision_of(request)?).await?;
                self.bot_detail_reply(request, 200, detail, &device).await.map(Some)
            }
            ("POST", ["chats"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Bots;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, write, &[read, Capability::ChatWrite]).await?;
                let bots = self.bot_registry()?;
                let chat = bots.create_chat(&device.id, bot_id, &key_of(request)?, &body).await?;
                self.json(request, 201, &chat).map(Some)
            }
            ("PATCH", ["capabilities"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotCapabilities;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let bots = self.bot_registry()?;
                let access = bots.update_access(&device.id, bot_id, &revision_of(request)?, &body).await?;
                self.json(request, 200, &access).map(Some)
            }
            ("GET", []) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Bot;
                let device = self.bot_device(request, ctx, path, read, &[]).await?;
                let detail = self.bot_registry()?.get(bot_id, &device.id).await?;
                self.bot_detail_reply(request, 200, detail, &device).await.map(Some)
            }
            ("PATCH", []) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Bot;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let bots = self.bot_registry()?;
                let activity = device.has(Capability::BotActivity) && self.bot_activity_wired();
                let messaging = self.holds_bot_messaging(&device);
                aiden_remote_proto::bot::parse_bot_identity_patch_request(&body, activity, messaging)
                    .map_err(|_| invalid("The Bot identity update is invalid."))?;
                let detail = bots.update_identity(bot_id, &revision_of(request)?, &body, &device.id).await?;
                self.bot_detail_reply(request, 200, detail, &device).await.map(Some)
            }
            ("DELETE", []) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Bot;
                self.bot_device(request, ctx, path, write, &[read]).await?;
                let bots = self.bot_registry()?;
                let revision = revision_of(request)?;
                if !bots.supports_delete() {
                    return Err(endpoint_unavailable());
                }
                bots.delete(bot_id, &revision).await?;
                Ok(Some(http::empty_reply(204)))
            }
            _ => Ok(None),
        }
    }

    /// Reading a Bot's session: the snapshot, its events, older entries and shared images.
    async fn bot_session_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        if request.method != "GET" {
            return Ok(None);
        }
        // The session is the Bot's transcript: reading any of it is a chat read.
        let (read, chat) = (Capability::BotRead, [Capability::ChatRead]);
        match rest {
            ["session"] => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotSession;
                let device = self.bot_device(request, ctx, path, read, &chat).await?;
                let mut session = self.bot_sessions()?.session(bot_id, self.session_audience(&device)).await?;
                let current = self.current_device(request, read).await?;
                require(&current, &chat)?;
                if current.id != device.id {
                    return Err(denied("Device authorization changed."));
                }
                require_retained(&device, &current, &SESSION_PROJECTION_GRANTS)?;
                if !self.holds_bot_peers(&current)
                    && let Some(entries) = session
                        .as_object_mut()
                        .and_then(|session| session.get_mut("entries"))
                        .and_then(Value::as_array_mut)
                {
                    entries.retain(|entry| text_of(entry, "type") != Some("peer"));
                }
                self.json(request, 200, &session).map(Some)
            }
            ["session", "events"] => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotSessionEvents;
                let device = self.bot_device(request, ctx, path, read, &chat).await?;
                // Registration crosses the revocation fence; a later revocation closes the stream.
                let admit = || self.deps().devices.acquire(&device.id, false).map(drop);
                let (sessions, audience) = (self.bot_sessions()?, self.session_audience(&device));
                let resume = header_value(request, "last-event-id").map(str::trim).filter(|cursor| !cursor.is_empty());
                let cursor = sessions.open_events(&device.id, bot_id, audience, resume, &admit).await?;
                Ok(Some(crate::sse::open_cursor_sse_boxed(
                    cursor,
                    self.deps().sse,
                    self.deps().shutdown.clone(),
                    None,
                    Vec::new(),
                )))
            }
            ["session", "entries"] => {
                ctx.route = RouteLabel::BotSessionEntries;
                let (before, limit) = session_page_query(query)?;
                let device = self.bot_device(request, ctx, path, read, &chat).await?;
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_older_entries())?;
                // The same projection as the session: a page never shows what the snapshot hides.
                let audience = BotSessionAudience { approval_plain_words: false, ..self.session_audience(&device) };
                let page = sessions.older_entries(bot_id, &before, limit, audience).await?;
                self.json(request, 200, &page).map(Some)
            }
            ["session", "images", entry_id] if is_safe_id(entry_id) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotSessionImage;
                let device = self.bot_device(request, ctx, path, read, &[]).await?;
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_images())?;
                require(&device, &[Capability::ChatRead, Capability::BotImages])?;
                let image = sessions.shared_image(bot_id, entry_id).await?;
                Ok(Some(image_reply(image)))
            }
            _ => Ok(None),
        }
    }

    /// Talking to a Bot: messages, attachments, its cards, hand-offs and pause.
    #[allow(clippy::too_many_lines)]
    async fn bot_turn_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        enum Turn<'a> {
            Send,
            Resume,
            Dismiss,
            Stop,
            Question(&'a str),
            Withdraw(&'a str),
            Plan(&'a str),
            Access(&'a str),
            Handoff(&'a str),
            OpenOnMac(&'a str),
            Issue(&'a str),
            Pause,
            Unpause,
        }
        let (read, write) = (Capability::BotRead, Capability::BotWrite);
        let method = request.method.clone();
        let (turn, label) = match (method.as_str(), rest) {
            ("POST", ["attachments"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotAttachment;
                let (body, raw) = read_attachment_upload_body(request).await?;
                let device = self.bot_device(request, ctx, path, write, &[read, Capability::ChatWrite]).await?;
                if raw {
                    require(&device, &[Capability::AttachmentsRaw])?;
                }
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_attachments())?;
                let staged = sessions.upload_attachment(&device.id, bot_id, &body).await?;
                return self.json(request, 201, &staged).map(Some);
            }
            ("DELETE", ["attachments", attachment_id]) if is_handle(attachment_id, "att_") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotAttachment;
                let device = self.bot_device(request, ctx, path, write, &[read, Capability::ChatWrite]).await?;
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_attachments())?;
                sessions.remove_attachment(&device.id, bot_id, attachment_id).await?;
                return Ok(Some(http::empty_reply(204)));
            }
            ("POST", ["messages"]) => (Turn::Send, RouteLabel::BotSession),
            ("POST", ["resume"]) => (Turn::Resume, RouteLabel::BotSession),
            ("POST", ["dismiss"]) => (Turn::Dismiss, RouteLabel::BotSession),
            ("POST", ["stop"]) => (Turn::Stop, RouteLabel::BotSession),
            ("POST", ["questions", id, "answer"]) if is_wait_id(id) => {
                (Turn::Question(id), RouteLabel::BotQuestionAnswer)
            }
            ("POST", ["queued", id, "withdraw"]) if id.len() <= 64 && is_bot_id(id) => {
                (Turn::Withdraw(id), RouteLabel::BotQueuedWithdraw)
            }
            ("POST", ["plans", id, "respond"]) if is_wait_id(id) => (Turn::Plan(id), RouteLabel::BotPlanRespond),
            ("POST", ["access-requests", id, "answer"]) if is_wait_id(id) => {
                (Turn::Access(id), RouteLabel::BotAccessRequestAnswer)
            }
            ("POST", ["handoffs", id, "answer"]) if is_wait_id(id) => (Turn::Handoff(id), RouteLabel::BotHandoffAnswer),
            ("POST", ["handoffs", id, "open-on-mac"]) if is_wait_id(id) => {
                (Turn::OpenOnMac(id), RouteLabel::BotHandoffOpenOnMac)
            }
            ("POST", ["issues", id, "act"]) if is_bot_id(id) => (Turn::Issue(id), RouteLabel::BotIssueAct),
            ("POST", ["pause"]) => (Turn::Pause, RouteLabel::BotPause),
            ("DELETE", ["pause"]) => (Turn::Unpause, RouteLabel::BotPause),
            _ => return Ok(None),
        };
        require_no_query(query)?;
        ctx.route = label;
        // Unpausing is a body-less DELETE; every other action takes a JSON body.
        let body = match turn {
            Turn::Unpause => Value::Null,
            _ => read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?,
        };
        let device = self.authenticate(request, ctx, &[write], path).await?;
        let sessions = match turn {
            // These surfaces say they are unwired before they name a missing grant.
            Turn::Plan(_) => {
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_plans())?;
                require(&device, &[read, Capability::BotPlans])?;
                sessions
            }
            Turn::Access(_) => {
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_access_requests())?;
                require(&device, &[read, Capability::BotAccessRequests])?;
                sessions
            }
            Turn::Handoff(_) | Turn::OpenOnMac(_) | Turn::Pause | Turn::Unpause => {
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_handoffs())?;
                require(&device, &[read, Capability::BotHandoffs])?;
                sessions
            }
            Turn::Issue(_) => {
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_issues())?;
                require(&device, &[read, Capability::BotIssues])?;
                sessions
            }
            Turn::Withdraw(_) => {
                // Only a device that is shown the queue may take a message back from it.
                require(&device, &[read, Capability::ChatWrite, Capability::BotActivity])?;
                let sessions = self.bot_sessions_with(|sessions| sessions.supports_withdraw_queued())?;
                if !self.bot_activity_wired() {
                    return Err(endpoint_unavailable());
                }
                sessions
            }
            Turn::Send => {
                require(&device, &[read, Capability::ChatWrite])?;
                key_of(request)?;
                self.bot_sessions()?
            }
            Turn::Resume | Turn::Dismiss | Turn::Stop | Turn::Question(_) => {
                require(&device, &[read])?;
                if matches!(turn, Turn::Resume) && body.get("acknowledgeUnknownCost").is_some() {
                    require(&device, &[Capability::ChatRead, Capability::BotRoutineModels])?;
                }
                key_of(request)?;
                self.bot_sessions()?
            }
        };
        let key = key_of(request)?;
        let (id, key, body) = (device.id.as_str(), key.as_str(), &body);
        let handoffs = self.holds_bot_handoffs(&device);
        let answer = match turn {
            Turn::Send => sessions.send(id, bot_id, key, body, handoffs).await?,
            Turn::Resume => {
                let routine_models = device.accepts_bot
                    && device.has(Capability::BotRoutineModels)
                    && self.extensions().bots.routine_models.is_some();
                sessions.resume(id, bot_id, key, body, handoffs, routine_models).await?
            }
            Turn::Dismiss => sessions.dismiss(id, bot_id, key, body, handoffs).await?,
            Turn::Stop => sessions.stop(id, bot_id, key, body, handoffs).await?,
            Turn::Question(wait_id) => sessions.answer_question(id, bot_id, wait_id, key, body, handoffs).await?,
            Turn::Withdraw(submission) => sessions.withdraw_queued(id, bot_id, submission, key, body).await?,
            Turn::Plan(plan_id) => sessions.respond_plan(id, bot_id, plan_id, key, body).await?,
            Turn::Access(wait_id) => sessions.answer_access_request(id, bot_id, wait_id, key, body).await?,
            Turn::Handoff(wait_id) => sessions.answer_handoff(id, bot_id, wait_id, key, body).await?,
            Turn::OpenOnMac(wait_id) => sessions.open_handoff_on_mac(id, bot_id, wait_id, key, body).await?,
            Turn::Issue(issue_id) => {
                let access_requests = self.holds_bot_access_requests(&device);
                sessions.act_issue(id, bot_id, issue_id, key, body, access_requests).await?
            }
            Turn::Pause => sessions.pause(id, bot_id, key, body).await?,
            Turn::Unpause => sessions.unpause(id, bot_id, key).await?,
        };
        self.json(request, 200, &answer).map(Some)
    }

    /// Revision 61 cards: a settings change, a skill, a lesson, or Undo on what a Bot learned.
    async fn bot_card_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        let (kind, item_id, action) = match rest {
            [kind, item_id, action] if request.method == "POST" && is_bot_id(item_id) => (*kind, *item_id, *action),
            _ => return Ok(None),
        };
        let settings = (kind, action) == ("settings-changes", "respond");
        let suggestion = matches!(
            (kind, action),
            ("skill-proposals" | "lessons", "respond") | ("lessons", "remove") | ("learning", "undo")
        );
        if !settings && !suggestion {
            return Ok(None);
        }
        ctx.route = if settings { RouteLabel::BotSettingsChange } else { RouteLabel::BotSuggestion };
        require_no_query(query)?;
        let device = self.authenticate(request, ctx, &[Capability::BotWrite], path).await?;
        let (sessions, grant) = if settings {
            (self.bot_sessions_with(|s| s.supports_settings_changes())?, Capability::BotSettingsChanges)
        } else {
            (self.bot_sessions_with(|s| s.supports_suggestions())?, Capability::BotSuggestions)
        };
        require(&device, &[Capability::BotRead, grant])?;
        let body = read_json_body(request, 256).await?;
        let answer = match (kind, action) {
            ("settings-changes", _) => sessions.respond_settings_change(bot_id, item_id, &body).await?,
            ("skill-proposals", _) => sessions.respond_skill_proposal(bot_id, item_id, &body).await?,
            ("learning", _) => sessions.undo_learning(bot_id, item_id, &body).await?,
            (_, "remove") => sessions.remove_lesson(bot_id, item_id, &body).await?,
            _ => sessions.respond_lesson(bot_id, item_id, &body).await?,
        };
        self.json(request, 200, &answer).map(Some)
    }

    /// A Bot's allow list and spending limits.
    async fn bot_limits_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        let (read, write) = (Capability::BotRead, Capability::BotWrite);
        let method = request.method.clone();
        match (method.as_str(), rest) {
            ("GET", ["allowed"]) => {
                ctx.route = RouteLabel::BotAllowed;
                let device = self.authenticate(request, ctx, &[read], path).await?;
                let allowed = self.extensions().bots.allowed.as_ref().ok_or_else(endpoint_unavailable)?;
                require(&device, &[Capability::BotAllowed])?;
                let params = strict_query_params(query, &["cursor"], "The allow list query is invalid.")?;
                let cursor = match params.first() {
                    None => None,
                    Some((_, cursor)) => Some(
                        aiden_remote_proto::bot::session::parse_bot_allowed_cursor(Some(&cursor.as_str().into()))
                            .map_err(|_| {
                                ServiceError::new(
                                    ErrorCode::InvalidRequest,
                                    "The allow list cursor is invalid. Refresh the list.",
                                    400,
                                )
                                .retryable()
                            })?,
                    ),
                };
                let page = allowed.list(&device.id, bot_id, cursor.as_deref()).await?;
                self.json(request, 200, &page).map(Some)
            }
            ("POST", ["allowed", entry_id, "remove"])
                if (1..=80).contains(&entry_id.len()) && is_url_safe(entry_id) =>
            {
                ctx.route = RouteLabel::BotAllowedRemove;
                require_no_query(query)?;
                let device = self.authenticate(request, ctx, &[write], path).await?;
                let allowed = self.extensions().bots.allowed.as_ref().ok_or_else(endpoint_unavailable)?;
                require(&device, &[read, Capability::BotAllowed])?;
                require_empty_json_object(&read_json_body(request, 64).await?)?;
                let page = allowed.remove(&device.id, bot_id, entry_id).await?;
                self.json(request, 200, &page).map(Some)
            }
            ("GET", ["spending"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotSpending;
                self.bot_device(request, ctx, path, read, &[]).await?;
                let spending = self.extensions().bots.spending.as_ref().ok_or_else(endpoint_unavailable)?;
                self.json(request, 200, &spending.bot(bot_id).await?).map(Some)
            }
            ("POST", ["spending", "allow-more"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotSpending;
                require_empty_json_object(&read_json_body(request, 64).await?)?;
                self.bot_device(request, ctx, path, write, &[read]).await?;
                let spending = self.extensions().bots.spending.as_ref().ok_or_else(endpoint_unavailable)?;
                let summary = spending.allow_more_bot(bot_id, &revision_of(request)?).await?;
                self.json(request, 200, &summary).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Routines, connection requests, memory and the proactive proposal routes.
    #[allow(clippy::too_many_lines)]
    async fn bot_routine_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        let (read, write) = (Capability::BotRead, Capability::BotWrite);
        let method = request.method.clone();
        match (method.as_str(), rest) {
            ("GET", ["routines"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotRoutines;
                self.bot_device(request, ctx, path, read, &[]).await?;
                let list = self.bot_sessions()?.list_routines(bot_id).await?;
                self.json(request, 200, &list).map(Some)
            }
            ("POST", ["routines"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotRoutines;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let key = key_of(request)?;
                let routine = self.bot_sessions()?.create_routine(&device.id, bot_id, &key, &body).await?;
                self.json(request, 201, &routine).map(Some)
            }
            ("PATCH", ["routines", routine_id]) if is_bot_id(routine_id) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotRoutines;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                self.bot_device(request, ctx, path, write, &[read]).await?;
                let revision = revision_of(request)?;
                let routine = self.bot_sessions()?.update_routine(bot_id, routine_id, &revision, &body).await?;
                self.json(request, 200, &routine).map(Some)
            }
            ("DELETE", ["routines", routine_id]) if is_bot_id(routine_id) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotRoutines;
                self.bot_device(request, ctx, path, write, &[read]).await?;
                let revision = revision_of(request)?;
                self.bot_sessions()?.delete_routine(bot_id, routine_id, &revision).await?;
                Ok(Some(http::empty_reply(204)))
            }
            ("POST", ["connection-requests"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotConnectionRequests;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let key = key_of(request)?;
                let receipt = self.bot_sessions()?.request_connection(&device.id, bot_id, &key, &body).await?;
                self.json(request, 200, &receipt).map(Some)
            }
            ("GET", ["memory"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotMemory;
                // Memory holds what the person said in chat: reading it is a chat read.
                self.bot_device(request, ctx, path, read, &[Capability::ChatRead]).await?;
                let memory = self.bot_sessions_with(|s| s.supports_memory())?.memory(bot_id).await?;
                self.json(request, 200, &memory).map(Some)
            }
            ("POST", ["memory", "edits"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotMemory;
                let body = read_json_body(request, 4_096).await?;
                let device = self.bot_device(request, ctx, path, write, &[read, Capability::ChatRead]).await?;
                let key = key_of(request)?;
                let sessions = self.bot_sessions_with(|s| s.supports_memory())?;
                let edited = sessions.edit_memory(&device.id, bot_id, &key, &body).await?;
                self.json(request, 200, &edited).map(Some)
            }
            ("POST", ["routine-proposals", proposal_id, "respond"]) if is_wait_id(proposal_id) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotRoutineProposals;
                let body = read_json_body(request, 1_024).await?;
                let device = self.bot_device(request, ctx, path, write, &[read]).await?;
                let key = key_of(request)?;
                let sessions = self.bot_sessions_with(|s| s.supports_proactive())?;
                let answer = sessions.respond_routine_proposal(&device.id, bot_id, proposal_id, &key, &body).await?;
                self.json(request, 200, &answer).map(Some)
            }
            ("GET", ["routine-suggestions"]) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::BotRoutineSuggestions;
                self.bot_device(request, ctx, path, read, &[]).await?;
                let sessions = self.bot_sessions_with(|s| s.supports_proactive())?;
                self.json(request, 200, &sessions.routine_suggestions(bot_id).await?).map(Some)
            }
            _ => Ok(None),
        }
    }

    /// Routine models and the interrupted-run cost status.
    #[allow(clippy::too_many_lines)]
    async fn bot_routine_model_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        enum Page<'a> {
            Directory,
            Resume,
            Settings(&'a str),
            Catalog(&'a str),
            Runs(&'a str),
        }
        let editing = request.method == "POST";
        let page = match (request.method.as_str(), rest) {
            ("GET", ["routine-models"]) => Page::Directory,
            ("GET", ["routine-resume-status"]) => Page::Resume,
            ("GET" | "POST", ["routine-models", id]) if is_bot_id(id) => Page::Settings(id),
            ("GET", ["routine-models", id, "catalog"]) if is_bot_id(id) => Page::Catalog(id),
            ("GET", ["routine-models", id, "runs"]) if is_bot_id(id) => Page::Runs(id),
            _ => return Ok(None),
        };
        require_no_query(query)?;
        ctx.route = RouteLabel::BotRoutineModels;
        let service: &Arc<dyn RemoteBotRoutineModelsHost> =
            self.extensions().bots.routine_models.as_ref().ok_or_else(|| {
                not_found(match page {
                    Page::Resume => "Routine resume status is not available on this computer.",
                    _ => "Routine models are not available on this computer.",
                })
            })?;
        let primary = match page {
            Page::Resume | Page::Catalog(_) => Capability::BotWrite,
            Page::Settings(_) if editing => Capability::BotWrite,
            _ => Capability::BotRead,
        };
        let required = vec![Capability::BotRead, Capability::ChatRead, Capability::BotRoutineModels];
        // The directory is one grant shorter: `bot:read` is already its primary.
        let device = self.bot_device(request, ctx, path, primary, &required).await?;
        require_bot_device(&device)?;
        let lifetime = Arc::new(RequestLifetime { required, ..self.lifetime(request, &device, primary) });
        if editing && let Page::Settings(routine_id) = page {
            let input = read_json_body(request, shared_parse::MUTATION_BYTES)
                .await
                .ok()
                .and_then(|body| shared_parse::parse_bot_routine_model_save(&body).ok())
                .filter(|input| {
                    text_of(input, "botId") == Some(bot_id) && text_of(input, "routineId") == Some(routine_id)
                })
                .ok_or_else(|| invalid("Invalid routine model change."))?;
            lifetime.assert_current().await?;
            let result = service.save(&input, Arc::clone(&lifetime) as Arc<dyn RemoteBotRequestLifetime>).await?;
            let result = shared_parse::parse_bot_routine_model_result(&result).map_err(broken)?;
            lifetime.assert_current().await?;
            let foreign = result.get("settings").is_some_and(|settings| {
                text_of(settings, "botId") != Some(bot_id) || text_of(settings, "routineId") != Some(routine_id)
            });
            if foreign || is_ok(&result) && result.get("mutationId") != input.get("mutationId") {
                return Err(identity_mismatch());
            }
            return self.json(request, 200, &result).map(Some);
        }
        let answer = match page {
            Page::Directory => {
                let directory = service.list_routines(bot_id).await?;
                let directory = shared_parse::parse_bot_routine_model_directory(&directory).map_err(broken)?;
                if text_of(&directory, "botId") != Some(bot_id) {
                    return Err(denied("Device authorization changed."));
                }
                directory
            }
            Page::Resume => {
                let status = service.resume_status(bot_id).await?;
                shared_parse::parse_bot_execution_resume_status(&status).map_err(broken)?
            }
            Page::Catalog(routine_id) => {
                let catalog = service.catalog(bot_id, routine_id).await?;
                shared_parse::parse_bot_routine_model_catalog(&catalog).map_err(broken)?
            }
            Page::Runs(routine_id) => {
                let runs = service.read_runs(bot_id, routine_id).await?;
                shared_parse::parse_bot_routine_model_runs(&runs).map_err(broken)?
            }
            Page::Settings(routine_id) => {
                let settings = service.read(bot_id, routine_id).await?;
                let settings = shared_parse::parse_bot_routine_model_settings(&settings).map_err(broken)?;
                if text_of(&settings, "botId") != Some(bot_id) || text_of(&settings, "routineId") != Some(routine_id) {
                    return Err(identity_mismatch());
                }
                settings
            }
        };
        lifetime.assert_current().await?;
        self.json(request, 200, &answer).map(Some)
    }

    /// Bot-to-Bot pairs, their exchanges and the evidence behind them.
    #[allow(clippy::too_many_lines)]
    async fn bot_peer_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        enum Page<'a> {
            Settings,
            Catalog,
            List,
            Detail(&'a str),
            Stop(&'a str),
            Evidence(&'a str, &'a str),
        }
        let editing = request.method == "POST";
        let page = match (request.method.as_str(), rest) {
            ("GET" | "POST", ["peers"]) => Page::Settings,
            ("GET", ["peers", "catalog"]) => Page::Catalog,
            ("GET", ["peer-exchanges"]) => Page::List,
            ("GET", ["peer-exchanges", id]) if is_bot_id(id) => Page::Detail(id),
            ("POST", ["peer-exchanges", id, "stop"]) if is_bot_id(id) => Page::Stop(id),
            ("GET", ["peer-exchanges", id, "evidence", kind @ ("source" | "result")]) if is_bot_id(id) => {
                Page::Evidence(id, kind)
            }
            _ => return Ok(None),
        };
        require_no_query(query)?;
        ctx.route = RouteLabel::BotPeers;
        let service = self
            .extensions()
            .bots
            .peers
            .clone()
            .filter(|peers| peers.is_ready())
            .ok_or_else(|| not_found("Bot messaging is not available on this computer."))?;
        let primary = if editing { Capability::BotWrite } else { Capability::BotRead };
        let mut required = vec![Capability::BotRead, Capability::BotPeers];
        if !matches!(page, Page::Settings | Page::Catalog) {
            required.push(Capability::ChatRead);
        }
        let device = self.bot_device(request, ctx, path, primary, &required).await?;
        require_bot_device(&device)?;
        let lifetime = Arc::new(RequestLifetime {
            required,
            peers: Some(Arc::clone(&service)),
            aborted: request.aborted.clone(),
            abort: request.abort.clone(),
            ..self.lifetime(request, &device, primary)
        });
        let owned = |exchange: &Value, exchange_id: &str| {
            if text_of(exchange, "id") == Some(exchange_id) && shared_parse::exchange_belongs_to(exchange, bot_id) {
                Ok(())
            } else {
                Err(identity_mismatch())
            }
        };
        lifetime.assert_current().await?;
        if editing {
            let raw = read_json_body(request, shared_parse::MUTATION_BYTES).await?;
            let result = if let Page::Stop(exchange_id) = page {
                let command = shared_parse::parse_bot_peer_stop_mutation(&raw)
                    .ok()
                    .filter(|c| text_of(c, "botId") == Some(bot_id) && text_of(c, "exchangeId") == Some(exchange_id))
                    .ok_or_else(|| invalid("Invalid exchange Stop request."))?;
                lifetime.assert_current().await?;
                let held = Arc::clone(&lifetime) as Arc<dyn RemoteBotRequestLifetime>;
                let result = service.stop(bot_id, exchange_id, &command, held).await?;
                let result = shared_parse::parse_bot_peer_stop_result(&result).map_err(broken)?;
                if is_ok(&result) && result.get("mutationId") != command.get("mutationId") {
                    return Err(identity_mismatch());
                }
                if let Some(exchange) = result.get("exchange") {
                    owned(exchange, exchange_id)?;
                }
                result
            } else {
                let command = shared_parse::parse_bot_peer_mutation(&raw)
                    .ok()
                    .filter(|command| text_of(command, "botId") == Some(bot_id))
                    .ok_or_else(|| invalid("Invalid pair change."))?;
                lifetime.assert_current().await?;
                let held = Arc::clone(&lifetime) as Arc<dyn RemoteBotRequestLifetime>;
                let result = service.mutate(bot_id, &command, held).await?;
                let result = shared_parse::parse_bot_peer_mutation_result(&result).map_err(broken)?;
                let foreign = result.get("snapshot").is_some_and(|s| text_of(s, "botId") != Some(bot_id));
                if foreign || is_ok(&result) && result.get("mutationId") != command.get("mutationId") {
                    return Err(identity_mismatch());
                }
                result
            };
            if let Err(error) = lifetime.assert_current().await {
                return Err(if is_ok(&result) { change_in_flight() } else { error });
            }
            return self.json(request, 200, &result).map(Some);
        }
        let of_bot = |value: Value| {
            if text_of(&value, "botId") == Some(bot_id) { Ok(value) } else { Err(identity_mismatch()) }
        };
        let answer = match page {
            Page::Settings => {
                of_bot(shared_parse::parse_bot_peer_settings(&service.settings(bot_id).await?).map_err(broken)?)?
            }
            Page::Catalog => {
                of_bot(shared_parse::parse_bot_peer_catalog(&service.catalog(bot_id).await?).map_err(broken)?)?
            }
            Page::List => {
                of_bot(shared_parse::parse_bot_peer_exchange_list(&service.exchanges(bot_id).await?).map_err(broken)?)?
            }
            Page::Evidence(exchange_id, kind) => {
                let raw = service
                    .evidence(bot_id, exchange_id, kind)
                    .await?
                    .ok_or_else(|| not_found("This exchange has no retained evidence of that kind."))?;
                let evidence = shared_parse::parse_bot_peer_evidence(&raw).map_err(broken)?;
                if text_of(&evidence, "exchangeId") != Some(exchange_id) || text_of(&evidence, "kind") != Some(kind) {
                    return Err(identity_mismatch());
                }
                evidence
            }
            Page::Detail(exchange_id) | Page::Stop(exchange_id) => {
                let raw = service
                    .exchange(bot_id, exchange_id)
                    .await?
                    .ok_or_else(|| not_found("This exchange is unavailable."))?;
                let exchange = shared_parse::parse_bot_peer_exchange_detail(&raw).map_err(broken)?;
                owned(&exchange, exchange_id)?;
                exchange
            }
        };
        lifetime.assert_current().await?;
        self.json(request, 200, &answer).map(Some)
    }

    /// A Bot's Open work and its evidence.
    async fn bot_open_work_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        let editing = request.method == "POST";
        let evidence = match (request.method.as_str(), rest) {
            ("GET" | "POST", ["open-work"]) => None,
            ("GET", ["open-work", item_id, "evidence", kind @ ("source" | "result")]) if is_bot_id(item_id) => {
                Some((*item_id, *kind))
            }
            _ => return Ok(None),
        };
        require_no_query(query)?;
        ctx.route = RouteLabel::BotOpenWork;
        let service = self
            .extensions()
            .bots
            .open_work
            .as_ref()
            .ok_or_else(|| not_found("Open work is not available on this computer."))?;
        let primary = if editing { Capability::BotWrite } else { Capability::BotRead };
        let required = [Capability::BotRead, Capability::ChatRead, Capability::BotOpenWork];
        let device = self.bot_device(request, ctx, path, primary, &required).await?;
        require_bot_device(&device)?;
        if let Some((item_id, kind)) = evidence {
            return self.open_work_evidence(request, &device, bot_id, item_id, kind).await.map(Some);
        }
        if !editing {
            let snapshot = service.snapshot(bot_id).await?;
            let peers = self.open_work_audience(request, &device, primary).await?;
            return self.json(request, 200, &project_remote_bot_open_work(&snapshot, peers)).map(Some);
        }
        let mutation = read_json_body(request, http::MAX_REQUEST_BODY_BYTES)
            .await
            .ok()
            .and_then(|body| parse_open_work_mutation(&body))
            .ok_or_else(|| invalid("Invalid Open work change."))?;
        let before = match text_of(&mutation, "action") {
            Some("add") => None,
            _ => Some(service.snapshot(bot_id).await?),
        };
        if !self.open_work_audience(request, &device, primary).await?
            && before.is_some_and(|before| !remote_bot_open_work_mutation_visible(&before, &mutation))
        {
            return Err(not_found("This work item is unavailable."));
        }
        // An accepted mutation keeps its durable identity across disconnects.
        let result = service.mutate_by_person(bot_id, &mutation).await?;
        let peers = match self.open_work_audience(request, &device, primary).await {
            Ok(peers) => peers,
            Err(_) if is_ok(&result) => return Err(change_in_flight()),
            Err(error) => return Err(error),
        };
        self.json(request, 200, &project_remote_bot_open_work_result(&result, peers)).map(Some)
    }

    /// Whether the device, authenticated again, may see work shared with other Bots.
    async fn open_work_audience(&self, request: &Request, device: &Device, primary: Capability) -> HostResult<bool> {
        let current = self.current_device(request, primary).await?;
        require(&current, &[Capability::BotRead, Capability::ChatRead, Capability::BotOpenWork])?;
        if current.id != device.id || !current.accepts_bot {
            return Err(denied("Device authorization changed."));
        }
        Ok(self.holds_bot_peers(&current))
    }

    async fn open_work_evidence(
        &self,
        request: &Request,
        device: &Device,
        bot_id: &str,
        item_id: &str,
        kind: &str,
    ) -> HostResult<Reply> {
        let service = self.extensions().bots.open_work.as_ref().ok_or_else(endpoint_unavailable)?;
        let before = service.snapshot(bot_id).await?;
        let items = |snapshot: &Value| -> Vec<Value> {
            snapshot.get("items").and_then(Value::as_array).cloned().unwrap_or_default()
        };
        if !self.holds_bot_peers(device)
            && !items(&project_remote_bot_open_work(&before, false))
                .iter()
                .any(|item| text_of(item, "id") == Some(item_id))
        {
            return Err(not_found("This work item is unavailable."));
        }
        let evidence = service
            .evidence(bot_id, item_id, kind)
            .await?
            .ok_or_else(|| not_found("This work item has no retained evidence of that kind."))?;
        let peers = self.open_work_audience(request, device, Capability::BotRead).await?;
        let shown = text_of(&evidence, "itemId");
        if !peers
            && items(&before).iter().any(|item| {
                text_of(item, "id") == shown
                    && item.get("source").and_then(|source| text_of(source, "kind")) == Some("peer")
            })
        {
            return Err(denied("Device authorization changed."));
        }
        self.json(request, 200, &evidence)
    }

    /// Connector watches. An unknown method or action still passes the credential and body checks.
    #[allow(clippy::too_many_lines)]
    async fn bot_watch_routes(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
        bot_id: &str,
        rest: &[&str],
    ) -> Routed {
        let (id, action) = match rest {
            ["watches"] => (None, None),
            ["watches", id] if is_bot_id(id) => (Some(*id), None),
            ["watches", id, action @ ("enabled" | "run")] if is_bot_id(id) => (Some(*id), Some(*action)),
            _ => return Ok(None),
        };
        require_no_query(query)?;
        ctx.route = RouteLabel::BotWatches;
        let service = self
            .extensions()
            .bots
            .watches
            .as_ref()
            .ok_or_else(|| not_found("Connector watches are not available on this computer."))?;
        let method = request.method.clone();
        let primary = if method == "GET" { Capability::BotRead } else { Capability::BotWrite };
        let required = vec![Capability::BotRead, Capability::BotWatches];
        let device = self.bot_device(request, ctx, path, primary, &required).await?;
        require_bot_device(&device)?;
        if id.is_none() && method == "GET" {
            let list = watch_result(service.list(bot_id).await)?;
            return self.json(request, 200, &list).map(Some);
        }
        let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
        // The path names the Bot and the watch, whatever the body says.
        let input = |allowed: &[&str], id: Option<&str>| -> HostResult<Value> {
            let mut fields = watch_fields(&body, allowed)?;
            fields.insert("botId", bot_id.into());
            if let Some(id) = id {
                fields.insert("id", id.into());
            }
            Ok(Value::Object(fields))
        };
        let (status, answer) = match (method.as_str(), id, action) {
            ("POST", Some("sources"), None) => {
                watch_fields(&body, &[])?;
                let lifetime = Arc::new(RequestLifetime {
                    required,
                    refusal: "This source inspection is no longer authorized.",
                    aborted: request.aborted.clone(),
                    abort: request.abort.clone(),
                    ..self.lifetime(request, &device, primary)
                });
                lifetime.assert_current().await?;
                let held = Arc::clone(&lifetime) as Arc<dyn RemoteBotRequestLifetime>;
                let sources = service.discover_sources(bot_id, held).await;
                let sources = watch_result(sources)?;
                lifetime.assert_current().await?;
                (200, Ok(sources))
            }
            ("POST", Some("test"), None) => {
                let input = input(&["id", "expectedRevision", "sourceChoiceId", "condition"], None)?;
                (200, service.test_check(&input).await)
            }
            ("POST", None, _) => {
                let fields = ["mutationId", "sourceChoiceId", "name", "prompt", "condition", "everyMinutes"];
                (201, service.create(&input(&fields, None)?).await)
            }
            ("PATCH", Some(_), None) => {
                let fields =
                    ["expectedRevision", "mutationId", "sourceChoiceId", "name", "prompt", "condition", "everyMinutes"];
                (200, service.update(&input(&fields, id)?).await)
            }
            ("DELETE", Some(_), None) => (200, service.remove(&input(&["expectedRevision", "mutationId"], id)?).await),
            ("POST", Some(_), Some("enabled")) => {
                (200, service.set_enabled(&input(&["expectedRevision", "mutationId", "enabled"], id)?).await)
            }
            ("POST", Some(_), Some("run")) => {
                (200, service.run_now(&input(&["expectedRevision", "mutationId"], id)?).await)
            }
            _ => return Err(not_found("This connector watch route does not exist.")),
        };
        self.json(request, status, &watch_result(answer)?).map(Some)
    }
}

/// `writeAttachmentContent(response, { bytes, mimeType })`: no hash, so no revalidation.
fn image_reply(image: super::BotImageContent) -> Reply {
    attachment_reply(&AttachmentContent { mime_type: image.mime_type, bytes: image.bytes, sha256: None }, None)
}

/// `parseBotOpenWorkMutation`, over the shared Open work parser.
fn parse_open_work_mutation(body: &Value) -> Option<Value> {
    let body: serde_json::Value = serde_json::from_str(&aiden_json::to_string(body)).ok()?;
    let mutation = aiden_bots::open_work::parse_bot_open_work_mutation(&body).ok()?;
    aiden_json::parse(&serde_json::to_string(&mutation).ok()?).ok()
}
