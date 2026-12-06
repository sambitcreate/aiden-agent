//! The request handler (`createAidenRemoteRequestHandler` in
//! `main/services/aiden-remote-router.ts`), v0.1 slice.
//!
//! Every request is matched against the generated route table. The v0.1 phone core loop is
//! wired; every other declared route answers the router's not-available error after the same
//! credential check, and anything undeclared is `This Aiden Remote endpoint does not exist.`
//! The handler is in-process (`Request` in, [`Reply`] out) so tests drive it without a socket.

use std::net::IpAddr;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::pairing::PairingService;
use aiden_remote_host::ports::{ModelsPort, WorkspacesPort};
use aiden_remote_host::streams::StreamService;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::dto::{ApprovalDecision, ApprovalScope};
use aiden_remote_proto::routes::{Method, RouteLabel, match_route, templates_of};
use aiden_remote_proto::tokens::{
    HOST_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES, NEGOTIABLE_CAPABILITIES, PROGRESS_CAPABILITIES,
};
use aiden_remote_proto::{Capability, ErrorCode};
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use crate::chats::{self, ChatService};
use crate::devices::{self, Credentials, Device, Devices, HostSupport};
use crate::http::{
    self, Negotiation, Reply, endpoint_unavailable, error_reply, idempotency_key, invalid, is_safe_id, is_workspace_id,
    require_no_query, single_raw_query_value, url_search_params, write_json,
};
use crate::sse::{SseTiming, open_cursor_sse};

/// A request body read up to a limit.
pub trait BodySource: Send + Sync {
    /// Reads the whole body; `payload_too_large` past `limit` bytes.
    fn read(&mut self, limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>>;
}

fn too_large() -> HostError {
    HostError::service(ErrorCode::PayloadTooLarge, "The request body is too large.", 413)
}

/// An in-memory body (tests and replays).
pub struct BytesBody(pub Vec<u8>);

impl BodySource for BytesBody {
    fn read(&mut self, limit: usize) -> BoxFut<'_, HostResult<Vec<u8>>> {
        let bytes = std::mem::take(&mut self.0);
        Box::pin(async move { if bytes.len() > limit { Err(too_large()) } else { Ok(bytes) } })
    }
}

/// One HTTP request as the router sees it.
pub struct Request {
    /// Upper-case method.
    pub method: String,
    /// The raw request target (path and query).
    pub target: String,
    /// Headers.
    pub headers: http::HeaderPairs,
    /// The body.
    pub body: Box<dyn BodySource>,
    /// The peer address (pairing budgets).
    pub peer: Option<IpAddr>,
}

impl Request {
    /// A request with no headers and an empty body.
    pub fn new(method: &str, target: &str) -> Self {
        Self {
            method: method.to_owned(),
            target: target.to_owned(),
            headers: http::HeaderPairs::default(),
            body: Box::new(BytesBody(Vec::new())),
            peer: None,
        }
    }

    /// Adds a header.
    #[must_use]
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push(name, value);
        self
    }

    /// Sets a JSON body with `content-type: application/json`.
    #[must_use]
    pub fn json(mut self, value: &Value) -> Self {
        let bytes = aiden_json::to_string(value).into_bytes();
        self.headers.push("content-type", "application/json");
        self.body = Box::new(BytesBody(bytes));
        self
    }

    /// Sets a raw body.
    #[must_use]
    pub fn raw_body(mut self, bytes: Vec<u8>) -> Self {
        self.body = Box::new(BytesBody(bytes));
        self
    }
}

/// `log(entry)`: what a request leaves behind. No ids beyond a device suffix, no paths with
/// identifiers, no bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestLog {
    /// `req_…`.
    pub request_id: String,
    /// The route label (`unknown` before one matched).
    pub route: &'static str,
    /// The method.
    pub method: String,
    /// The query-free canonical template (`/chats/:chatId`).
    pub route_path: Option<String>,
    /// Status.
    pub status: u16,
    /// Latency.
    pub latency_ms: i64,
    /// Last eight characters of the device id.
    pub device_id_suffix: Option<String>,
    /// The error code of a failure.
    pub error_code: Option<String>,
}

/// `GET /usage`'s source: the privacy-safe aggregate for a range.
pub trait UsageSource: Send + Sync {
    /// `summary(range)`.
    fn summary(&self, range: &str) -> HostResult<Value>;
}

/// What the router serves from.
pub struct RouterDeps {
    /// `instanceId`.
    pub instance_id: String,
    /// The computer's display name.
    pub display_name: Arc<dyn Fn() -> String + Send + Sync>,
    /// `appVersion`.
    pub app_version: String,
    /// `/health?detail=host` platform (`mac`, `linux`, …).
    pub platform: Option<String>,
    /// `/server` `host.platform` (`darwin`, `linux`, `other`).
    pub host_platform: &'static str,
    /// `/server` `host.kind` (`desktop`, `server`).
    pub host_kind: &'static str,
    /// The saved connection mode.
    pub connection_mode: Arc<dyn Fn() -> String + Send + Sync>,
    /// The device registry.
    pub devices: Arc<dyn Devices>,
    /// Pairing.
    pub pairing: Option<Arc<PairingService>>,
    /// Chats.
    pub chats: Option<Arc<ChatService>>,
    /// Streams.
    pub streams: Option<StreamService>,
    /// Workspaces.
    pub workspaces: Option<Arc<dyn WorkspacesPort>>,
    /// Models.
    pub models: Option<Arc<dyn ModelsPort>>,
    /// Usage.
    pub usage: Option<Arc<dyn UsageSource>>,
    /// Wall clock.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Randomness (request ids).
    pub random: Arc<dyn RandomSource>,
    /// The request log sink.
    pub log: Arc<dyn Fn(&RequestLog) + Send + Sync>,
    /// SSE timing.
    pub sse: SseTiming,
    /// Closes open event streams (server stop).
    pub shutdown: CancellationToken,
}

/// The request handler.
pub struct Router {
    deps: RouterDeps,
}

/// `aidenRemoteServerFeatures(device, support)`: the feature tokens this host announces to
/// `device`, in the TS order. Host-wide Inbox signals are desktop-only; phones decode the
/// summary fields without the token.
pub fn server_features(deps: &RouterDeps, device: &Device) -> Vec<&'static str> {
    let desktop = device.is_desktop();
    let mut out = Vec::new();
    let Some(chats) = deps.chats.as_ref() else {
        return out;
    };
    out.push("chat-summaries-v1");
    if chats.supports_read_markers() {
        out.push("chat-read-state-v1");
    }
    // Inbox triage (revision 52): every device type; the route still needs `chat:write`.
    if chats.supports_triage() {
        out.push("chat-triage-v1");
    }
    if desktop {
        out.push("inbox-signals-v1");
    }
    if deps.streams.as_ref().is_some_and(StreamService::supports_run_input) {
        out.push("chat-run-input-v1");
    }
    if deps.streams.as_ref().is_some_and(StreamService::supports_question_prompts) {
        out.push("chat-question-prompts-v1");
    }
    if chats.supports_skills() {
        out.push("chat-skills-v1");
    }
    out.push("chat-messages-window-v1");
    out.push("chat-messages-window-metadata-v1");
    out.push("chat-visuals-v1");
    if chats.supports_forks() {
        out.push("chat-fork-v1");
    }
    if chats.supports_fork_summaries() {
        out.push("chat-fork-summary-v1");
    }
    out
}

struct Ctx {
    request_id: String,
    route: RouteLabel,
    device_suffix: Option<String>,
    authorization: Option<devices::Authorization>,
}

fn header_value<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request.headers.get(name)
}

/// `requiredHeader(request, "if-match" | "idempotency-key")`: one printable value, 1–128 bytes.
fn required_header(request: &Request, name: &str) -> HostResult<String> {
    let label = if name == "if-match" { "If-Match" } else { "Idempotency-Key" };
    match header_value(request, name) {
        Some(value) if (1..=128).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b)) => {
            Ok(value.to_owned())
        }
        _ => Err(HostError::service(ErrorCode::InvalidRequest, format!("{label} is required and invalid."), 400)),
    }
}

/// `parseMarkRead`: exactly `{}` or `{ throughMessageId }`.
fn parse_mark_read(body: &Value) -> HostResult<Option<String>> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The read request is invalid.", 400);
    let record = body.as_object().ok_or_else(invalid)?;
    if record.keys().any(|key| key != "throughMessageId") {
        return Err(invalid());
    }
    match record.get("throughMessageId") {
        None => Ok(None),
        Some(value) => {
            let id = value.as_str().ok_or_else(invalid)?;
            if !is_safe_id(id) {
                return Err(invalid());
            }
            Ok(Some(id.to_owned()))
        }
    }
}

/// `writeAttachmentContent`: the image, its content security policy, and a hash ETag.
fn attachment_reply(content: &chats::AttachmentContent, if_none_match: Option<&str>) -> Reply {
    let etag = content.sha256.as_ref().map(|sha256| format!("\"{sha256}\""));
    let mut headers = http::response_headers(&content.mime_type);
    headers.push(("content-security-policy".into(), "default-src 'none'; sandbox".into()));
    if let Some(etag) = &etag {
        headers.push(("etag".into(), etag.clone()));
        if http::if_none_match_satisfied(if_none_match, etag) {
            headers.retain(|(name, _)| name != "content-type" && name != "etag");
            headers.push(("etag".into(), etag.clone()));
            return Reply { status: 304, headers, body: http::ReplyBody::Empty };
        }
    }
    headers.push(("content-length".into(), content.bytes.len().to_string()));
    Reply { status: 200, headers, body: http::ReplyBody::Full(content.bytes.clone()) }
}

fn negotiation(request: &Request) -> Negotiation {
    Negotiation {
        get: request.method == "GET",
        if_none_match: header_value(request, "if-none-match").map(str::to_owned),
        accept_encoding: header_value(request, "accept-encoding").map(str::to_owned),
    }
}

/// `readJsonBody(request, maximumBytes)`.
pub async fn read_json_body(request: &mut Request, maximum: usize) -> HostResult<Value> {
    let content_type = header_value(request, "content-type").map(str::to_ascii_lowercase);
    let media = content_type.as_deref().and_then(|value| value.split(';').next()).map(str::trim);
    if media != Some("application/json") {
        return Err(HostError::service(
            ErrorCode::InvalidRequest,
            "This endpoint requires an application/json request body.",
            415,
        ));
    }
    if let Some(declared) = header_value(request, "content-length")
        && (declared.is_empty()
            || !declared.bytes().all(|b| b.is_ascii_digit())
            || declared.parse::<f64>().map_or(true, |length| length > maximum as f64))
    {
        return Err(too_large());
    }
    let bytes = request.body.read(maximum).await?;
    if bytes.is_empty() {
        return Err(invalid("The request body is required."));
    }
    let text = String::from_utf8(bytes).map_err(|_| invalid("The request body must be valid UTF-8 JSON."))?;
    aiden_remote_proto::strict_json::parse_remote_json(&text, "request JSON data")
        .map_err(|_| invalid("The request body must be valid JSON with unique safe fields."))
}

fn require_empty_object(value: &Value) -> HostResult<()> {
    match value.as_object() {
        Some(object) if object.is_empty() => Ok(()),
        _ => Err(invalid("This request body must be an empty JSON object.")),
    }
}

/// `healthDetailQuery(query)`.
fn health_detail_query(query: &str) -> HostResult<bool> {
    match query {
        "" => Ok(false),
        "detail=host" => Ok(true),
        _ => Err(invalid("The health query is invalid.")),
    }
}

fn strict_query_params(query: &str, allowed: &[&str], message: &str) -> HostResult<Vec<(String, String)>> {
    let params = url_search_params(query);
    for (key, _) in &params {
        if !allowed.contains(&key.as_str()) || params.iter().filter(|(k, _)| k == key).count() != 1 {
            return Err(invalid(message));
        }
    }
    Ok(params)
}

/// `chatSummariesQuery(query)`.
fn chat_summaries_query(query: &str) -> HostResult<(u32, Option<String>)> {
    let message = "The chat summaries query is invalid.";
    if query.is_empty() {
        return Ok((aiden_remote_proto::CHAT_SUMMARY_DEFAULT_LIMIT, None));
    }
    let params = strict_query_params(query, &["limit", "cursor"], message)?;
    let get = |key: &str| params.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let limit = match get("limit") {
        None => aiden_remote_proto::CHAT_SUMMARY_DEFAULT_LIMIT,
        Some(raw) if (1..=3).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit()) => {
            raw.parse::<u32>().map_err(|_| invalid(message))?
        }
        Some(_) => return Err(invalid(message)),
    };
    let cursor = get("cursor");
    if !(1..=aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT).contains(&limit)
        || cursor.as_ref().is_some_and(|c| {
            c.is_empty()
                || c.chars().count() > aiden_remote_proto::CHAT_SUMMARY_MAX_CURSOR_LENGTH
                || !c.bytes().all(|b| (0x21..=0x7e).contains(&b))
        })
    {
        return Err(invalid(message));
    }
    Ok((limit, cursor))
}

/// `chatsQuery(query)`.
fn chats_query(query: &str) -> HostResult<Option<String>> {
    let message = "The chats query is invalid.";
    let workspace = single_raw_query_value(query, "workspaceId", message)?;
    if let Some(id) = &workspace
        && !is_safe_id(id)
    {
        return Err(invalid(message));
    }
    Ok(workspace)
}

/// `usageQuery(query)`.
fn usage_query(query: &str) -> HostResult<String> {
    let params = url_search_params(query);
    let range = params.iter().find(|(k, _)| k == "range").map_or("30d", |(_, v)| v.as_str());
    if params.len() != 1 || !["7d", "30d", "90d", "1y", "all", "month"].contains(&range) {
        return Err(invalid("The usage range is invalid."));
    }
    Ok(range.to_owned())
}

/// `chatMessagesQuery(query)`.
fn chat_messages_query(query: &str) -> HostResult<(Option<String>, u32)> {
    let mut before: Option<String> = None;
    let mut limit: Option<u32> = None;
    let malformed = || invalid("The message window query is invalid.");
    for component in if query.is_empty() { Vec::new() } else { query.split('&').collect() } {
        let (name, value) = component.split_once('=').unwrap_or((component, ""));
        if name == "before" && before.is_none() && is_safe_id(value) {
            before = Some(value.to_owned());
        } else if name == "limit"
            && limit.is_none()
            && (1..=4).contains(&value.len())
            && !value.starts_with('0')
            && value.bytes().all(|b| b.is_ascii_digit())
        {
            let parsed = value.parse::<u32>().map_err(|_| malformed())?;
            if parsed > chats::MESSAGES_WINDOW_MAX_LIMIT {
                return Err(invalid(&format!(
                    "The message window limit must be between 1 and {}.",
                    chats::MESSAGES_WINDOW_MAX_LIMIT
                )));
            }
            limit = Some(parsed);
        } else {
            return Err(malformed());
        }
    }
    Ok((before, limit.unwrap_or(chats::MESSAGES_WINDOW_DEFAULT_LIMIT)))
}

/// `streamAfter(request, query)`.
fn stream_after(request: &Request, query: &str) -> HostResult<u64> {
    let message = "The stream cursor is invalid.";
    let after = single_raw_query_value(query, "after", message)?;
    let last_event_id = if request.headers.count("last-event-id") > 1 {
        return Err(invalid("Last-Event-ID is invalid."));
    } else {
        header_value(request, "last-event-id").map(str::to_owned)
    };
    if let (Some(after), Some(last)) = (&after, &last_event_id)
        && after != last
    {
        return Err(invalid("Stream cursors disagree."));
    }
    let value = after.or(last_event_id).unwrap_or_else(|| "0".to_owned());
    let well_formed = value == "0"
        || ((1..=16).contains(&value.len()) && !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit()));
    let parsed = if well_formed { value.parse::<u64>().ok() } else { None };
    parsed.filter(|n| *n <= aiden_remote_proto::MAX_SAFE_INTEGER).ok_or_else(|| invalid(message))
}

/// `approvalDecision(body)`.
fn approval_decision(value: &Value) -> HostResult<(ApprovalDecision, Option<ApprovalScope>)> {
    let refused = || invalid("The approval response is invalid.");
    let record = value.as_object().ok_or_else(refused)?;
    if record.keys().any(|k| k != "decision" && k != "scope") {
        return Err(refused());
    }
    let decision = match record.get("decision").and_then(Value::as_str) {
        Some("allow") => ApprovalDecision::Allow,
        Some("deny") => ApprovalDecision::Deny,
        _ => return Err(refused()),
    };
    let scope = match record.get("scope") {
        None => None,
        Some(scope) => {
            let parsed = match scope.as_str() {
                Some("once") => ApprovalScope::Once,
                Some("chat") => ApprovalScope::Chat,
                Some("always") => ApprovalScope::Always,
                _ => return Err(refused()),
            };
            if decision != ApprovalDecision::Allow {
                return Err(refused());
            }
            Some(parsed)
        }
    };
    Ok((decision, scope))
}

/// `parseDeviceIdentityRequest(body)`.
fn device_identity(value: &Value) -> HostResult<String> {
    let shape = || invalid("The device identity must contain one valid name.");
    let record = value.as_object().ok_or_else(shape)?;
    if record.len() != 1 {
        return Err(shape());
    }
    let name = record.get("name").ok_or_else(shape)?;
    aiden_remote_host::state::document::normalize_display_name_value(name)
        .map_err(|_| invalid("The device identity name must be 1–80 visible characters."))
}

/// `remoteRouteTemplate(route, requestPath)`: the matching `:param` template with the fewest
/// parameter segments.
pub fn remote_route_template(route: RouteLabel, path: &str) -> Option<String> {
    let segments: Vec<&str> = path.split('/').collect();
    let mut best: Option<(&str, usize)> = None;
    for template in templates_of(route) {
        let declared: Vec<&str> = template.split('/').collect();
        if declared.len() != segments.len() {
            continue;
        }
        let mut parameters = 0;
        let matched = declared.iter().zip(&segments).all(|(expected, actual)| {
            if expected.starts_with(':') {
                parameters += 1;
                true
            } else {
                expected == actual
            }
        });
        if matched && best.is_none_or(|(_, count)| parameters < count) {
            best = Some((template, parameters));
        }
    }
    best.map(|(template, _)| template.to_owned())
}

/// `unavailableBotChatResource(resource)`.
fn unavailable_resource(resource: &str) -> HostError {
    match resource {
        "approval" => HostError::service(ErrorCode::ApprovalExpired, "This approval is no longer available.", 409),
        "stream" => HostError::service(ErrorCode::NotFound, "This Aiden stream is unavailable.", 404),
        _ => HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404),
    }
}

/// `requireChatAccess(chats, device, chatId, access, resource)`. No Bot chat is reachable on a
/// v0.1 host: retained Bot authority is not wired, so a Bot chat reads as unavailable.
/// `parseAidenRemoteQuestionRespondRequest`: the structural shape only; answer semantics are
/// checked against the stored prompt before the questionnaire settles.
fn question_respond_request(value: &Value) -> HostResult<()> {
    // `renderer/shared/ask-user-question.ts` bounds (`aiden_composer_core::ask_user_question`).
    const ASK_USER_MAX_QUESTIONS: usize = 4;
    const ASK_USER_MAX_OPTIONS: usize = 5;
    const ASK_USER_MAX_LABEL_LENGTH: usize = 60;
    const ASK_USER_MAX_CUSTOM_ANSWER_LENGTH: usize = 4_000;
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The question response is invalid.", 400);
    let exact = |object: &Object, keys: &[&str]| object.keys().all(|key| keys.contains(&key.as_str()));
    let text = |value: Option<&Value>, maximum: usize| {
        value.and_then(Value::as_str).is_some_and(|text| !text.is_empty() && text.chars().count() <= maximum)
    };
    let body = value.as_object().ok_or_else(invalid)?;
    if !exact(body, &["cancelled", "answers"]) || !body.get("cancelled").and_then(Value::as_bool).is_some() {
        return Err(invalid());
    }
    let answers = body.get("answers").and_then(Value::as_array).ok_or_else(invalid)?;
    if answers.len() > ASK_USER_MAX_QUESTIONS {
        return Err(invalid());
    }
    for answer in answers {
        let answer = answer.as_object().ok_or_else(invalid)?;
        let index_ok = answer
            .get("questionIndex")
            .and_then(Value::as_f64)
            .is_some_and(|index| index >= 0.0 && index.fract() == 0.0 && index <= 9_007_199_254_740_991.0);
        if !index_ok {
            return Err(invalid());
        }
        let ok = match answer.get("kind").and_then(Value::as_str) {
            Some("option") => {
                exact(answer, &["questionIndex", "kind", "answer"])
                    && text(answer.get("answer"), ASK_USER_MAX_LABEL_LENGTH)
            }
            Some("custom") => {
                exact(answer, &["questionIndex", "kind", "answer"])
                    && text(answer.get("answer"), ASK_USER_MAX_CUSTOM_ANSWER_LENGTH)
            }
            Some("multi") => {
                exact(answer, &["questionIndex", "kind", "selected"])
                    && answer.get("selected").and_then(Value::as_array).is_some_and(|selected| {
                        let unique: std::collections::HashSet<&str> =
                            selected.iter().filter_map(Value::as_str).collect();
                        (1..=ASK_USER_MAX_OPTIONS).contains(&selected.len())
                            && unique.len() == selected.len()
                            && selected.iter().all(|entry| text(Some(entry), ASK_USER_MAX_LABEL_LENGTH))
                    })
            }
            _ => false,
        };
        if !ok {
            return Err(invalid());
        }
    }
    Ok(())
}

fn require_chat_access(chats: &ChatService, chat_id: &str, resource: &str) -> HostResult<()> {
    match chats.classify(chat_id) {
        Ok(classification) if classification.bot_id.is_none() => Ok(()),
        _ => Err(unavailable_resource(resource)),
    }
}

/// Why a negotiable capability cannot be granted here, checked in the TS order.
fn negotiation_refusal(device: &Device, capability: Capability, support: HostSupport) -> Option<HostError> {
    let token = capability.as_str();
    let not_found = |message: &str| Some(HostError::service(ErrorCode::NotFound, message, 404));
    if token.starts_with("app-controls:") {
        return Some(HostError::service(
            ErrorCode::CapabilityDenied,
            "Allow paired-device chat controls in Aiden Agent on your computer first.",
            403,
        ));
    }
    if let Some(message) = opt_in_group_message(token) {
        if support.opt_ins().contains(&capability) {
            return None;
        }
        return not_found(message);
    }
    match token {
        "live:voice" => {
            if device.is_desktop() {
                return Some(HostError::service(
                    ErrorCode::CapabilityDenied,
                    "Live voice calls are made from a paired phone.",
                    403,
                ));
            }
            return not_found("Live voice is unavailable on this Aiden installation.");
        }
        "agents:worktrees" => return not_found("Agent worktree metadata is unavailable on this Aiden installation."),
        "agents:background-v1" => {
            return not_found("Background agent progress is unavailable on this Aiden installation.");
        }
        "agents:control-v1" => {
            return not_found("Delegated agent controls are unavailable on this Aiden installation.");
        }
        "agents:questions-v1" => {
            return not_found("Delegated agent questions are unavailable on this Aiden installation.");
        }
        "agents:acceptance-v1" => {
            return not_found("Delegated agent acceptance status is unavailable on this Aiden installation.");
        }
        "agents:custom-v1" => {
            return not_found("Delegated custom agent names are unavailable on this Aiden installation.");
        }
        "agents:usage-v1" => {
            return not_found("Delegated agent usage summaries are unavailable on this Aiden installation.");
        }
        "agents:watchdog-v1" => {
            return not_found("Delegated agent watchdog status is unavailable on this Aiden installation.");
        }
        "agents:workflows-v1" => {
            return not_found("Delegated agent workflow summaries are unavailable on this Aiden installation.");
        }
        "agents:workflow-resume-v1" => {
            return not_found("Delegated workflow resume is unavailable on this Aiden installation.");
        }
        _ => {}
    }
    if capability == Capability::SimulatorsControl {
        if !device.is_desktop() {
            return Some(HostError::service(
                ErrorCode::CapabilityDenied,
                "Only paired computers may control this Mac's simulators.",
                403,
            ));
        }
        return not_found("Simulators are unavailable on this Aiden installation.");
    }
    if MOBILE_SIMULATOR_CAPABILITIES.contains(&capability) {
        if device.is_desktop() {
            return Some(HostError::service(
                ErrorCode::CapabilityDenied,
                "Paired computers control simulators with simulators:control.",
                403,
            ));
        }
        return not_found("Simulators are unavailable on this Aiden installation.");
    }
    if HOST_CAPABILITIES.contains(&capability) {
        if !device.is_desktop() && !aiden_remote_host::state::document::is_phone_run(capability) {
            return Some(HostError::service(
                ErrorCode::CapabilityDenied,
                "Only paired computers may observe or control this computer's runs.",
                403,
            ));
        }
        return not_found("Run control is not available on this computer.");
    }
    if devices::is_bot_opt_in(capability) {
        // The advertised check is the only gate: no Bot opt-in is advertised in v0.1.
        return not_found("This Bot capability is unavailable on this Aiden installation.");
    }
    not_found("This progress capability is unavailable on this Aiden installation.")
}

/// The `unavailable` text of the opt-in group holding `token`.
fn opt_in_group_message(token: &str) -> Option<&'static str> {
    Some(match token {
        "bot:cards" | "bot:memory-text" => "Bot sessions are unavailable on this Aiden installation.",
        "bot:activity" => "Bot chat activity is unavailable on this Aiden installation.",
        "bot:messaging" => "Bot messaging is unavailable on this Aiden installation.",
        "bot:allowed" => "Bot allow lists are unavailable on this Aiden installation.",
        "bot:plans" => "Bot plans are unavailable on this Aiden installation.",
        "bot:access-requests" => "Bot access requests are unavailable on this Aiden installation.",
        "bot:handoffs" | "bot:handoff-notes" | "bot:handoff-on-mac" => {
            "Bot hand-offs are unavailable on this Aiden installation."
        }
        "bot:images" => "Bot images are unavailable on this Aiden installation.",
        "bot:needs-you" => "Bot attention is unavailable on this Aiden installation.",
        "bot:last-active" => "Bot recency is unavailable on this Aiden installation.",
        "bot:issues" => "Bot issues are unavailable on this Aiden installation.",
        "schedule:cards" => "Schedule cards are unavailable on this Aiden installation.",
        "approval:cards" | "approval:plain-words" => "Approval cards are unavailable on this Aiden installation.",
        "approvals:settings" => "Approval settings are unavailable on this Aiden installation.",
        "bot:settings-changes" => "Bot settings changes are unavailable on this Aiden installation.",
        "bot:suggestions" => "Bot suggestions are unavailable on this Aiden installation.",
        "bot:templates" => "Bot templates are unavailable on this Aiden installation.",
        "chat:jobs" => "Background jobs are unavailable on this Aiden installation.",
        "attachments:raw" => "Picture uploads are unavailable on this Aiden installation.",
        "chat:new-worktree" => "New worktrees are unavailable on this Aiden installation.",
        "chat:continue-in-new-chat" => "Continuing in a new chat is unavailable on this Aiden installation.",
        "stream:snapshot-reasons" => "Stream snapshot reasons are unavailable on this Aiden installation.",
        "chat:agent-slider" => "The Agent Slider is unavailable on this Aiden installation.",
        _ => return None,
    })
}

fn parse_capability_update(value: &Value) -> HostResult<Vec<Capability>> {
    let refused = || invalid("The requested capabilities are not negotiable.");
    let record = value.as_object().ok_or_else(refused)?;
    if record.len() != 1 {
        return Err(refused());
    }
    let entries = record.get("accepts").and_then(Value::as_array).ok_or_else(refused)?;
    if entries.is_empty() || entries.len() > NEGOTIABLE_CAPABILITIES.len() {
        return Err(refused());
    }
    let mut out: Vec<Capability> = Vec::new();
    for entry in entries {
        let capability = entry.as_str().and_then(Capability::parse).ok_or_else(refused)?;
        if !NEGOTIABLE_CAPABILITIES.contains(&capability) || out.contains(&capability) {
            return Err(refused());
        }
        out.push(capability);
    }
    Ok(out)
}

fn label_param_ok(label: RouteLabel, value: &str) -> bool {
    match label {
        RouteLabel::Workspace => is_workspace_id(value),
        _ => is_safe_id(value),
    }
}

impl Router {
    /// A router over `deps`.
    pub fn new(deps: RouterDeps) -> Self {
        Self { deps }
    }

    /// The dependencies (the server reads the shutdown token).
    pub fn deps(&self) -> &RouterDeps {
        &self.deps
    }

    fn support(&self) -> HostSupport {
        HostSupport {
            stream_replay: self.deps.streams.is_some() && self.deps.chats.is_some(),
            bots: false,
            skills: self.deps.chats.as_ref().is_some_and(|chats| chats.supports_skills()),
            questions: self.deps.streams.as_ref().is_some_and(StreamService::supports_question_prompts),
        }
    }

    fn request_id(&self) -> String {
        let bytes = self.deps.random.bytes(18).unwrap_or_else(|_| vec![0; 18]);
        format!("req_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Handles one request: never fails; errors become envelopes.
    pub async fn handle(&self, mut request: Request) -> Reply {
        let started = (self.deps.now)();
        let mut ctx =
            Ctx { request_id: self.request_id(), route: RouteLabel::Unknown, device_suffix: None, authorization: None };
        let mut path_for_log: Option<String> = None;
        let result = self.route(&mut request, &mut ctx, &mut path_for_log).await;
        // The authorization fence releases once the response is decided.
        ctx.authorization = None;
        let (reply, error_code) = match result {
            Ok(reply) => (reply, None),
            Err(error) => {
                let safe = error.as_service_error();
                (error_reply(&ctx.request_id, &safe), Some(safe.code.as_str().to_owned()))
            }
        };
        let entry = RequestLog {
            request_id: ctx.request_id.clone(),
            route: ctx.route.as_str(),
            method: request.method.clone(),
            route_path: path_for_log.and_then(|path| remote_route_template(ctx.route, &path)),
            status: reply.status,
            latency_ms: ((self.deps.now)() - started).max(0),
            device_id_suffix: ctx.device_suffix.clone(),
            error_code,
        };
        (self.deps.log)(&entry);
        reply
    }

    async fn authenticate(
        &self,
        request: &Request,
        ctx: &mut Ctx,
        required: &[Capability],
        path: &str,
    ) -> HostResult<Device> {
        let credentials = Credentials {
            protocol_version: header_value(request, "aiden-protocol-version"),
            authorization: header_value(request, "authorization"),
        };
        let device = devices::authenticate(self.deps.devices.as_ref(), &credentials, required).await?;
        let tracks = request.method != "GET" && path != "/simulators" && !path.starts_with("/simulators/");
        ctx.authorization = Some(self.deps.devices.acquire(&device.id, tracks)?);
        let suffix: String = {
            let chars: Vec<char> = device.id.chars().collect();
            chars[chars.len().saturating_sub(8)..].iter().collect()
        };
        ctx.device_suffix = Some(suffix);
        Ok(device)
    }

    fn json(&self, request: &Request, status: u16, value: &Value) -> HostResult<Reply> {
        write_json(&negotiation(request), status, value)
    }

    fn chats(&self) -> HostResult<&Arc<ChatService>> {
        self.deps.chats.as_ref().ok_or_else(endpoint_unavailable)
    }

    fn streams(&self) -> HostResult<(&StreamService, &Arc<ChatService>)> {
        match (&self.deps.streams, &self.deps.chats) {
            (Some(streams), Some(chats)) => Ok((streams, chats)),
            _ => Err(endpoint_unavailable()),
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn route(&self, request: &mut Request, ctx: &mut Ctx, log_path: &mut Option<String>) -> HostResult<Reply> {
        if request.headers.count("origin") > 0 {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                "Browser-origin requests are not accepted by Aiden Remote.",
                403,
            ));
        }
        let (path, query) = http::request_target(&request.target)?;
        *log_path = Some(path.clone());
        let not_exist = || HostError::service(ErrorCode::NotFound, "This Aiden Remote endpoint does not exist.", 404);
        let method = Method::parse(&request.method);
        let matched = method
            .and_then(|m| match_route(m, &path))
            .filter(|found| found.params.iter().all(|(_, value)| label_param_ok(found.spec.label, value)));
        let Some(found) = matched else {
            // A router template with no OpenAPI operation (the signed webhook links and the
            // simulator action family) keeps its label in the log; v0.1 serves none of them.
            if let Some((label, _)) = aiden_remote_proto::ROUTE_TEMPLATES
                .iter()
                .find(|(label, _)| *label != RouteLabel::Unknown && remote_route_template(*label, &path).is_some())
            {
                ctx.route = *label;
                return Err(endpoint_unavailable());
            }
            return Err(not_exist());
        };
        let label = found.spec.label;
        let first_param = found.params.first().map(|(_, v)| v.clone()).unwrap_or_default();
        match label {
            RouteLabel::Health => {
                ctx.route = label;
                let detail = health_detail_query(&query)?;
                let mut body = Object::new();
                body.insert("ok", true.into());
                body.insert("protocolVersion", Value::from(f64::from(aiden_remote_proto::PROTOCOL_VERSION)));
                if detail {
                    body.insert("instanceId", self.deps.instance_id.as_str().into());
                    body.insert("displayName", (self.deps.display_name)().into());
                    if let Some(platform) = &self.deps.platform {
                        body.insert("platform", platform.as_str().into());
                    }
                    body.insert("contractRevision", Value::from(f64::from(aiden_remote_proto::CONTRACT_REVISION)));
                    body.insert("pairingRequests", false.into());
                }
                self.json(request, 200, &Value::Object(body))
            }
            RouteLabel::PairingExchange => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let pairing = self.deps.pairing.as_ref().ok_or_else(endpoint_unavailable)?;
                let source = request.peer.map_or_else(|| "unknown".to_owned(), source_identity);
                let mut result = pairing.exchange(&body, &source).await?;
                // The registry stores Electron's full legacy grant (so the device keeps it when
                // Electron serves the profile); the phone is told only what this host serves.
                let support = self.support();
                if let Some(granted) =
                    result.as_object_mut().and_then(|o| o.get_mut("capabilities")).and_then(Value::as_array_mut)
                {
                    granted.retain(|c| {
                        c.as_str().and_then(Capability::parse).is_none_or(|c| {
                            !aiden_remote_proto::tokens::LEGACY_CAPABILITIES.contains(&c) || support.serves_legacy(c)
                        })
                    });
                }
                self.json(request, 200, &result)
            }
            RouteLabel::PairingManualBootstrap => {
                require_no_query(&query)?;
                ctx.route = label;
                require_empty_object(&read_json_body(request, 64).await?)?;
                let pairing = self.deps.pairing.as_ref().ok_or_else(endpoint_unavailable)?;
                let bootstrap = pairing.manual_bootstrap()?;
                self.json(request, 200, &bootstrap)
            }
            RouteLabel::Server => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ServerRead], &path).await?;
                let projection = self.server_projection(&device);
                self.json(request, 200, &projection)
            }
            RouteLabel::DeviceIdentity => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ServerRead], &path).await?;
                let name = device_identity(&read_json_body(request, 1_024).await?)?;
                let updated = self.deps.devices.update_device_name(&device.id, &name).await?.ok_or_else(|| {
                    HostError::service(ErrorCode::CredentialRevoked, "This device is no longer available.", 403)
                })?;
                self.json(request, 200, &aiden_json::json!({ "name": updated.as_str() }))
            }
            RouteLabel::DeviceCapabilities => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ServerRead], &path).await?;
                let accepts = parse_capability_update(&read_json_body(request, 1_024).await?)?;
                let support = self.support();
                let advertised = devices::advertised_server_capabilities(&device, support);
                for capability in &accepts {
                    if let Some(refusal) = negotiation_refusal(&device, *capability, support) {
                        return Err(refusal);
                    }
                    if devices::is_bot_opt_in(*capability) && !advertised.contains(capability) {
                        return Err(HostError::service(
                            ErrorCode::NotFound,
                            "This Bot capability is unavailable on this Aiden installation.",
                            404,
                        ));
                    }
                }
                let tokens: Vec<String> = accepts.iter().map(|c| c.as_str().to_owned()).collect();
                let updated = self.deps.devices.upgrade_capabilities(&device.id, &tokens).await?.ok_or_else(|| {
                    HostError::service(ErrorCode::CredentialRevoked, "This device is no longer available.", 403)
                })?;
                let negotiated = Device {
                    accepts_progress: device.accepts_progress
                        || accepts.iter().any(|c| PROGRESS_CAPABILITIES.contains(c)),
                    ..device
                };
                let served = devices::served_capabilities(&negotiated, &updated, support);
                let list: Vec<Value> = served.iter().map(|c| Value::from(c.as_str())).collect();
                let mut body = Object::new();
                body.insert("capabilities", Value::Array(list));
                self.json(request, 200, &Value::Object(body))
            }
            RouteLabel::Workspaces if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let workspaces = self.deps.workspaces.as_ref().ok_or_else(endpoint_unavailable)?;
                let mut body = Object::new();
                body.insert("workspaces", Value::Array(workspaces.list()?));
                self.json(request, 200, &Value::Object(body))
            }
            RouteLabel::Workspace if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let workspaces = self.deps.workspaces.as_ref().ok_or_else(endpoint_unavailable)?;
                let workspace = workspaces.get(&first_param)?.ok_or_else(|| {
                    HostError::service(ErrorCode::NotFound, "This Aiden workspace no longer exists.", 404)
                })?;
                self.json(request, 200, &workspace)
            }
            RouteLabel::Models => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let models = self.deps.models.as_ref().ok_or_else(endpoint_unavailable)?;
                let list = models.list()?;
                self.json(request, 200, &list)
            }
            RouteLabel::Usage => {
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ServerRead], &path).await?;
                let usage = self.deps.usage.as_ref().ok_or_else(endpoint_unavailable)?;
                let summary = usage.summary(&usage_query(&query)?)?;
                self.json(request, 200, &summary)
            }
            RouteLabel::Chats if request.method == "GET" => {
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                let list = chats.list(chats_query(&query)?.as_deref())?;
                self.json(request, 200, &list)
            }
            RouteLabel::ChatSummaries => {
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                let (limit, cursor) = chat_summaries_query(&query)?;
                let page = chats.list_summaries(limit, cursor.as_deref())?;
                self.json(request, 200, &page)
            }
            RouteLabel::Chats if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self.chats()?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                let created = chats.create(&device.id, &key, &body).await?;
                self.json(request, 201, &created)
            }
            RouteLabel::Chat if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &first_param, "chat")?;
                let chat = chats.get(&first_param)?;
                self.json(request, 200, &chat)
            }
            RouteLabel::Chat if request.method == "PATCH" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let revision = required_header(request, "if-match")?;
                let chats = self.chats()?;
                require_chat_access(chats, &first_param, "chat")?;
                let renamed = chats.rename(&first_param, &revision, &body)?;
                self.json(request, 200, &renamed)
            }
            RouteLabel::Chat if request.method == "DELETE" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let revision = required_header(request, "if-match")?;
                let chats = self.chats()?;
                require_chat_access(chats, &first_param, "chat")?;
                chats.remove(&first_param, &revision)?;
                Ok(http::empty_reply(204))
            }
            RouteLabel::ChatMove if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self.chats()?;
                let revision = required_header(request, "if-match")?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                require_chat_access(chats, &first_param, "chat")?;
                let moved = chats.move_chat(&device.id, &first_param, &revision, &key, &body).await?;
                self.json(request, 200, &moved)
            }
            RouteLabel::ChatRead => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, 1_024).await?;
                let through = parse_mark_read(&body)?;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &first_param, "chat")?;
                chats.mark_read(&first_param, through.as_deref())?;
                Ok(http::empty_reply(204))
            }
            RouteLabel::ChatAttachment if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                // Raw picture bodies need `attachments:raw` (v0.5), which this host never grants.
                let content_type = header_value(request, "content-type").unwrap_or_default().to_ascii_lowercase();
                let mime = content_type.split(';').next().unwrap_or_default().trim().to_owned();
                if matches!(mime.as_str(), "image/png" | "image/jpeg") {
                    self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                    return Err(crate::devices::capability_denied());
                }
                let body =
                    read_json_body(request, aiden_remote_host::attachments::MAX_ATTACHMENT_REQUEST_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &first_param, "chat")?;
                let uploaded = chats.upload_attachment(&device.id, &first_param, &body)?;
                self.json(request, 201, &uploaded)
            }
            RouteLabel::ChatAttachment
                if request.method == "DELETE"
                    && found.param("attachmentId").is_some_and(aiden_remote_host::attachments::is_attachment_id) =>
            {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self.chats()?;
                let chat_id = found.param("chatId").unwrap_or_default().to_owned();
                let attachment_id = found.param("attachmentId").unwrap_or_default().to_owned();
                require_chat_access(chats, &chat_id, "chat")?;
                chats.remove_attachment(&device.id, &chat_id, &attachment_id)?;
                Ok(http::empty_reply(204))
            }
            RouteLabel::ChatAttachment if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                let chat_id = found.param("chatId").unwrap_or_default();
                let attachment_id = found.param("attachmentId").unwrap_or_default();
                require_chat_access(chats, chat_id, "chat")?;
                let content = chats.attachment_content(chat_id, attachment_id)?;
                Ok(attachment_reply(&content, header_value(request, "if-none-match")))
            }
            RouteLabel::ChatTriage => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, 1_024).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self.chats()?;
                if !chats.supports_triage() {
                    return Err(endpoint_unavailable());
                }
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                require_chat_access(chats, &first_param, "chat")?;
                let triage = chats.set_triage(&device.id, &first_param, &key, &body).await?;
                self.json(request, 200, &triage)
            }
            RouteLabel::StreamInputs => {
                require_no_query(&query)?;
                ctx.route = label;
                // TS order: authenticate, then the key, then the body, then whether input is wired.
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let (streams, chats) = self.streams()?;
                if !streams.supports_run_input() {
                    return Err(endpoint_unavailable());
                }
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &chat_id, "stream")?;
                let result = streams.submit_input(&device.id, &first_param, &body, &key).await?;
                self.json(request, 200, &result)
            }
            RouteLabel::Turns => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self.chats()?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                require_chat_access(chats, &first_param, "chat")?;
                let accepted = chats.start_turn(&device.id, &first_param, &key, &body).await?;
                self.json(request, 202, &accepted)
            }
            RouteLabel::Stream => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let (streams, chats) = self.streams()?;
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &chat_id, "stream")?;
                let status = streams.status(&device.id, &first_param)?;
                self.json(request, 200, &status.to_value())
            }
            RouteLabel::StreamEvents => {
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let (streams, chats) = self.streams()?;
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &chat_id, "stream")?;
                let after = stream_after(request, &query)?;
                let cursor = streams.open_events(
                    &device.id,
                    &first_param,
                    after,
                    device.has(Capability::StreamSnapshotReasons),
                )?;
                Ok(open_cursor_sse(cursor, self.deps.sse, self.deps.shutdown.child_token(), None))
            }
            RouteLabel::StreamApproval => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let (streams, chats) = self.streams()?;
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &chat_id, "stream")?;
                let pending = streams.pending_approval(&device.id, &first_param)?;
                let approval = match pending {
                    None => Value::Null,
                    Some(pending) => {
                        let mut value = pending.to_value();
                        let required = streams.approval_required_capability(&device.id, &pending.approval_id)?;
                        if required.is_some_and(|c| !device.has(c))
                            && let Some(object) = value.as_object_mut()
                        {
                            object.insert("canAllow", false.into());
                        }
                        value
                    }
                };
                let mut body = Object::new();
                if !approval.is_null() {
                    body.insert("approval", approval);
                }
                self.json(request, 200, &Value::Object(body))
            }
            RouteLabel::StreamCancel => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                let (streams, chats) = self.streams()?;
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &chat_id, "stream")?;
                let status = streams.cancel(&device.id, &first_param, &key).await?;
                self.json(request, 202, &status.to_value())
            }
            RouteLabel::StreamQuestion => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let (streams, chats) = self.streams()?;
                if !streams.supports_question_prompts() {
                    return Err(endpoint_unavailable());
                }
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &chat_id, "stream")?;
                let view = streams.question_view(&device.id, &first_param)?;
                self.json(request, 200, &view)
            }
            RouteLabel::QuestionRespond => {
                require_no_query(&query)?;
                ctx.route = label;
                // TS order: the body's structural shape, then authentication, then the key, then
                // whether the host answers questions.
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                question_respond_request(&body)?;
                let device = self.authenticate(request, ctx, &[Capability::QuestionsRespond], &path).await?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                let (streams, chats) = self.streams()?;
                if !streams.supports_question_prompts() {
                    return Err(endpoint_unavailable());
                }
                let prompt_id = first_param.clone();
                // As with approvals: chat access is checked while the question is live; once it
                // is gone, `respond_question` replays this key's outcome or answers
                // `question_expired` itself.
                if let Ok(chat_id) = streams.question_chat_id(&device.id, &prompt_id) {
                    require_chat_access(chats, &chat_id, "stream")?;
                }
                let answer = streams.respond_question(&device.id, &prompt_id, &body, &key).await?;
                self.json(request, 200, &answer)
            }
            RouteLabel::ApprovalRespond => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let (decision, scope) = approval_decision(&body)?;
                let device = self.authenticate(request, ctx, &[Capability::ApprovalRespond], &path).await?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                let (streams, chats) = self.streams()?;
                let approval_id = first_param.clone();
                // TS runs chat access and the required-capability check inside the idempotent
                // action, so a retried key replays its recorded answer even after the approval
                // was resolved and removed. Run the checks only while the approval is live; once
                // it is gone, `respond_approval` replays this key's outcome or answers
                // `approval_expired` itself.
                if let Ok(chat_id) = streams.approval_chat_id(&device.id, &approval_id) {
                    require_chat_access(chats, &chat_id, "approval")?;
                    if decision == ApprovalDecision::Allow
                        && let Ok(Some(required)) = streams.approval_required_capability(&device.id, &approval_id)
                        && !device.has(required)
                    {
                        return Err(devices::capability_denied());
                    }
                }
                let answer = streams.respond_approval(&device.id, &approval_id, decision, &key, scope).await?;
                self.json(request, 200, &answer)
            }
            RouteLabel::ChatFork if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, 4_096).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats =
                    self.deps.chats.as_ref().filter(|chats| chats.supports_forks()).ok_or_else(endpoint_unavailable)?;
                let revision = required_header(request, "if-match")?;
                let key = idempotency_key(header_value(request, "idempotency-key"))?;
                require_chat_access(chats, &first_param, "chat")?;
                let forked = chats.fork(&device.id, &first_param, &revision, &key, &body).await?;
                self.json(request, 201, &forked)
            }
            RouteLabel::ChatForkSummary if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let action = found.params.get(1).map(|(_, value)| value.as_str()).unwrap_or_default();
                let chats = self
                    .deps
                    .chats
                    .as_ref()
                    .filter(|chats| chats.supports_fork_summaries() && matches!(action, "retry" | "skip" | "cancel"))
                    .ok_or_else(endpoint_unavailable)?;
                require_chat_access(chats, &first_param, "chat")?;
                let settled = match action {
                    "retry" => chats.retry_fork_summary(&first_param)?,
                    "skip" => chats.skip_fork_summary(&first_param)?,
                    _ => chats.cancel_fork_summary(&first_param)?,
                };
                self.json(request, 200, &settled)
            }
            RouteLabel::ChatSkills if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self
                    .deps
                    .chats
                    .as_ref()
                    .filter(|chats| chats.supports_skills())
                    .ok_or_else(endpoint_unavailable)?;
                // `requireNegotiatedProgressCapability(device, "skills:invoke")`.
                if !(device.accepts_progress && device.has(Capability::SkillsInvoke)) {
                    return Err(devices::capability_denied());
                }
                require_chat_access(chats, &first_param, "chat")?;
                let catalog =
                    chats.chat_skill_catalog(&device.id, &first_param, device.has(Capability::AppControlsRead)).await?;
                self.json(request, 200, &catalog)
            }
            RouteLabel::ChatMessages => {
                ctx.route = label;
                let (before, limit) = chat_messages_query(&query)?;
                self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &first_param, "chat")?;
                let window = chats.messages_window(&first_param, before.as_deref(), limit)?;
                self.json(request, 200, &window)
            }
            _ => {
                // Declared but not served by a v0.1 host.
                ctx.route = label;
                if found.spec.authenticated {
                    self.authenticate(request, ctx, &[], &path).await?;
                }
                Err(endpoint_unavailable())
            }
        }
    }

    /// The `/server` projection for `device`.
    pub fn server_projection(&self, device: &Device) -> Value {
        let support = self.support();
        let capabilities = devices::served_capabilities(device, &device.capabilities, support);
        let mut body = Object::new();
        body.insert("protocolVersion", Value::from(f64::from(aiden_remote_proto::PROTOCOL_VERSION)));
        body.insert("instanceId", self.deps.instance_id.as_str().into());
        body.insert("name", (self.deps.display_name)().into());
        body.insert("appVersion", self.deps.app_version.as_str().into());
        body.insert("capabilities", Value::Array(capabilities.iter().map(|c| Value::from(c.as_str())).collect()));
        if !device.name.is_empty() {
            body.insert("deviceName", device.name.as_str().into());
        }
        if devices::receives_server_capabilities(device) {
            let advertised = devices::advertised_server_capabilities(device, support);
            body.insert(
                "serverCapabilities",
                Value::Array(advertised.iter().map(|c| Value::from(c.as_str())).collect()),
            );
        }
        body.insert("connectionMode", (self.deps.connection_mode)().into());
        body.insert(
            "features",
            Value::Array(server_features(&self.deps, device).into_iter().map(Value::from).collect()),
        );
        body.insert("serverTime", aiden_remote_proto::time::iso_millis((self.deps.now)()).unwrap_or_default().into());
        let mut host = Object::new();
        host.insert("platform", self.deps.host_platform.into());
        host.insert("kind", self.deps.host_kind.into());
        body.insert("host", Value::Object(host));
        Value::Object(body)
    }
}

/// `sourceIdentity(request)` on the LAN listener: the peer address.
fn source_identity(ip: IpAddr) -> String {
    let text = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or_else(|| v6.to_string(), |v4| format!("::ffff:{v4}")),
        IpAddr::V4(v4) => v4.to_string(),
    };
    if text.len() <= 128 { text } else { "unknown".to_owned() }
}

/// A `ServiceError` for tests and the app.
pub fn service_error(error: &HostError) -> ServiceError {
    error.as_service_error()
}
