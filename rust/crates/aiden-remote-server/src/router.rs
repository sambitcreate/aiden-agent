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
use aiden_remote_proto::routes::{Method, RouteLabel, RouteMatch, match_route, templates_of};
use aiden_remote_proto::tokens::{
    HOST_CAPABILITIES, MOBILE_SIMULATOR_CAPABILITIES, NEGOTIABLE_CAPABILITIES, PROGRESS_CAPABILITIES,
};
use aiden_remote_proto::{Capability, ErrorCode};
use base64::Engine as _;
use tokio_util::sync::CancellationToken;

use futures_util::FutureExt as _;

use crate::chats::{self, ChatAccess, ChatMutationGuard, ChatService, Classification, RetainedBotChatRequest};
use crate::devices::{self, Credentials, Device, Devices, HostSupport};
use crate::http::{
    self, Negotiation, Reply, ReplyBody, endpoint_unavailable, error_reply, idempotency_key, invalid, is_safe_id,
    is_workspace_id, require_no_query, single_raw_query_value, url_search_params, write_json,
};
use crate::sse::{SseTiming, open_cursor_sse};
use aiden_devices::shared::{DEVICE_ID_PATTERN, DeviceSettings, LOCAL_DEVICE_HOST_ID};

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
    /// True on the loopback companion Tailscale Serve proxies to (`acceptStrippedBasePath`).
    pub tailscale: bool,
    /// Whether the requesting connection is gone (a socket close aborts a project clone);
    /// `None` when the caller cannot observe it.
    pub aborted: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Async disconnect signal for long-lived handlers (pairing-request long-poll).
    pub abort: Option<tokio::sync::watch::Receiver<bool>>,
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
            tailscale: false,
            aborted: None,
            abort: None,
        }
    }

    /// Reports the requesting connection's closure (a socket close aborts a clone).
    #[must_use]
    pub fn with_aborted(mut self, aborted: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        self.aborted = Some(aborted);
        self
    }

    /// Reports the requesting connection's closure asynchronously (long-poll abort).
    #[must_use]
    pub fn with_abort(mut self, abort: tokio::sync::watch::Receiver<bool>) -> Self {
        self.abort = Some(abort);
        self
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

/// `dependencies.peerRoutes()`: route trust hints disclosed only to authenticated desktops on `/server`.
pub type PeerRoutesFn = Arc<dyn Fn() -> BoxFut<'static, HostResult<Vec<Value>>> + Send + Sync>;

/// The v0.3 surfaces a desktop host wires in addition to the core router ports. Kept apart from
/// [`RouterDeps`] so the core (and `aiden serve`) construct unchanged; a host that wires these
/// gets the matching `/server` features, capability vocabulary and routes.
#[derive(Clone, Default)]
pub struct RouterExtensions {
    /// Exactly which feature tokens the host announces (default: derived from the core ports).
    pub features: Option<ServerFeatureSupport>,
    /// Every legacy grant is served (a full desktop host; `aiden serve` keeps the v0.1 subset).
    pub all_legacy_capabilities: bool,
    /// Progress grants this host serves beyond the core (tasks, agents, …).
    pub progress: Vec<Capability>,
    /// Opt-in grants this host serves.
    pub opt_ins: Vec<Capability>,
    /// Workspace creation/rename/deletion.
    pub workspaces: Option<Arc<dyn aiden_remote_host::ports::WorkspaceManagementPort>>,
    /// `GET /workspaces` and `GET /workspaces/{id}` when the host projects more than
    /// `RouterDeps::workspaces` (the desktop's cached Git summaries).
    pub workspace_read: Option<Arc<dyn aiden_remote_host::ports::WorkspacesPort>>,
    /// The folder browser.
    pub workspace_browser: Option<Arc<dyn aiden_remote_host::ports::WorkspaceBrowserPort>>,
    /// Workspace files.
    pub files: Option<Arc<dyn aiden_remote_host::ports::FilesPort>>,
    /// Workspace Git.
    pub git: Option<Arc<dyn aiden_remote_host::ports::GitPort>>,
    /// Scheduled tasks.
    pub schedules: Option<Arc<dyn aiden_remote_host::ports::SchedulesPort>>,
    /// Approval mode and rules.
    pub approval_settings: Option<Arc<dyn aiden_remote_host::ports::ApprovalSettingsPort>>,
    /// Provider creation.
    pub providers: Option<Arc<dyn aiden_remote_host::ports::ProvidersPort>>,
    /// The host feed.
    pub host_feed: Option<Arc<dyn aiden_remote_host::ports::HostFeedPort>>,
    /// A live host feed (`HostFeedService`); preferred over [`RouterExtensions::host_feed`].
    pub host_feed_live: Option<Arc<aiden_remote_host::host_feed::HostFeedService>>,
    /// Chat progress projections and agent controls.
    pub progress_port: Option<Arc<dyn aiden_remote_host::ports::ChatProgressPort>>,
    /// Host run streams and controls (`/runs/*`).
    pub host_runs: Option<Arc<dyn aiden_remote_host::ports::HostRunsPort>>,
    /// The host's background jobs.
    pub background_jobs: Option<Arc<dyn aiden_remote_host::ports::BackgroundJobsPort>>,
    /// Chat UI panels.
    pub app_controls: Option<Arc<dyn aiden_remote_host::ports::AppControlsPort>>,
    /// Whether the person allows paired-device chat controls right now (drives the advertisement).
    pub app_controls_enabled: bool,
    /// Unauthenticated desktop connection requests.
    pub pairing_requests: Option<Arc<aiden_remote_host::pairing_requests::PairingRequestService>>,
    /// The global Memory switch (`GET`/`PATCH /memory/settings`).
    pub memory_settings: Option<Arc<dyn aiden_remote_host::memory_settings::MemorySettingsPort>>,
    /// Authenticated desktop peer route hints (`GET /server` `peerRoutes`, `peer-routes-v1`).
    pub peer_routes: Option<PeerRoutesFn>,
    /// Contract revision 71: a workspace's saved pages (`GET /workspaces/{id}/artifacts` and
    /// `GET /workspaces/{id}/artifacts/{artifactId}/document`).
    pub workspace_artifacts: Option<Arc<crate::workspace_artifacts::AidenRemoteWorkspaceArtifactService>>,
    /// Remote on-device speech (`/speech*`).
    pub speech: Option<Arc<crate::speech::AidenRemoteSpeechServiceCore>>,
    /// Remote Read Aloud playback (`/read-aloud`, `/chats/:id/read-aloud*`).
    pub read_aloud: Option<Arc<dyn crate::read_aloud::RemoteReadAloudHost>>,
    /// Simulator sharing (`/simulators*`, `/simulators/hub/*`).
    pub simulators: Option<Arc<dyn crate::simulators::AidenRemoteSimulatorRelay>>,
    /// Live voice calls from paired phones (`/live*`).
    pub live_voice: Option<Arc<aiden_live::remote_live_voice::AidenRemoteLiveVoiceService>>,
    /// Remote Bots & Spending ports (`/bots*`, `/bot-presets`, `/spending/bots`, `/chats/:id/spending*`).
    pub bots: crate::bots::RemoteBotsExtensions,
    /// Optional observer invoked for every incoming request (test telemetry).
    pub on_request: Option<OnRequestFn>,
}

/// Optional request observer hook (`RouterExtensions::on_request`).
pub type OnRequestFn = Arc<dyn Fn(&Request) + Send + Sync>;

impl RouterExtensions {
    /// A full desktop host: every feature advertised, every legacy grant served, and the
    /// revision-71 progress vocabulary offered when the progress port is wired.
    pub fn desktop_progress(port: Arc<dyn aiden_remote_host::ports::ChatProgressPort>) -> Self {
        Self {
            features: Some(ServerFeatureSupport {
                tasks: true,
                agents: true,
                agent_interrupt: true,
                ..ServerFeatureSupport::default()
            }),
            all_legacy_capabilities: true,
            progress: vec![
                Capability::TasksRead,
                Capability::AgentsRead,
                Capability::AgentsWorktrees,
                Capability::AgentsBackgroundV1,
                Capability::AgentsControlV1,
                Capability::AgentsQuestionsV1,
                Capability::AgentsAcceptanceV1,
                Capability::AgentsCustomV1,
                Capability::AgentsUsageV1,
                Capability::AgentsWatchdogV1,
                Capability::AgentsWorkflowsV1,
                Capability::AgentsWorkflowResumeV1,
            ],
            progress_port: Some(port),
            ..Self::default()
        }
    }
}

/// The request handler.
pub struct Router {
    deps: RouterDeps,
    extensions: RouterExtensions,
    simulator_relays: Arc<crate::simulators::SimulatorRelayRegistry>,
}

pub use crate::features::{ServerFeatureSupport, server_features};

/// The opt-in grants in `/server` advertisement order, which is wire-visible
/// (`OPT_IN_CAPABILITY_GROUPS`).
const OPT_IN_CAPABILITIES: [Capability; 31] = [
    Capability::BotCards,
    Capability::BotActivity,
    Capability::BotMessaging,
    Capability::BotAllowed,
    Capability::BotPlans,
    Capability::BotAccessRequests,
    Capability::BotHandoffs,
    Capability::BotHandoffNotes,
    Capability::BotHandoffOnMac,
    Capability::BotImages,
    Capability::BotRoutineModels,
    Capability::BotPeers,
    Capability::BotNeedsYou,
    Capability::BotLastActive,
    Capability::BotMemoryText,
    Capability::BotOpenWork,
    Capability::BotWatches,
    Capability::BotIssues,
    Capability::ScheduleCards,
    Capability::ApprovalCards,
    Capability::ApprovalPlainWords,
    Capability::ApprovalsSettings,
    Capability::BotSettingsChanges,
    Capability::BotSuggestions,
    Capability::BotTemplates,
    Capability::ChatJobs,
    Capability::AttachmentsRaw,
    Capability::ChatNewWorktree,
    Capability::ChatContinueInNewChat,
    Capability::StreamSnapshotReasons,
    Capability::ChatAgentSlider,
];

/// The feature support this router's own surfaces imply.
fn support_from_deps(deps: &RouterDeps) -> ServerFeatureSupport {
    let Some(chats) = deps.chats.as_ref() else {
        return ServerFeatureSupport::default();
    };
    ServerFeatureSupport {
        chat_summaries: true,
        read_state: chats.supports_read_markers(),
        triage: chats.supports_triage(),
        // Host-wide Inbox signals are desktop-only; `server_features` filters the audience.
        inbox_signals: true,
        run_input: deps.streams.as_ref().is_some_and(StreamService::supports_run_input),
        question_prompts: deps.streams.as_ref().is_some_and(StreamService::supports_question_prompts),
        skills: chats.supports_skills(),
        messages_window: true,
        visuals: true,
        visual_viewer: chats.supports_visual_viewer(),
        browser_recordings: chats.supports_browser_recordings(),
        fork: chats.supports_forks(),
        fork_summary: chats.supports_fork_summaries(),
        context_pressure: chats.supports_context_pressure(),
        ..ServerFeatureSupport::default()
    }
}

/// What one request has established so far.
pub(crate) struct Ctx {
    request_id: String,
    pub(crate) route: RouteLabel,
    device_suffix: Option<String>,
    authorization: Option<devices::Authorization>,
}

pub(crate) fn header_value<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request.headers.get(name)
}

/// `requiredHeader(request, "if-match" | "idempotency-key")`: one printable value, 1–128 bytes.
pub(crate) fn required_header(request: &Request, name: &str) -> HostResult<String> {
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
pub(crate) fn attachment_reply(content: &chats::AttachmentContent, if_none_match: Option<&str>) -> Reply {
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
    read_json_body_encoded(request, maximum, false).await
}

/// `readJsonBody(request, maximumBytes, encoding)`: `gzip` decodes exactly one bounded member
/// (`decodeAidenRemoteSpeechGzip`) before the UTF-8 and strict JSON checks.
async fn read_json_body_encoded(request: &mut Request, maximum: usize, gzip: bool) -> HostResult<Value> {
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
    let bytes = if gzip { crate::speech::decode_aiden_remote_speech_gzip(&bytes)? } else { bytes };
    let text = String::from_utf8(bytes).map_err(|_| invalid("The request body must be valid UTF-8 JSON."))?;
    aiden_remote_proto::strict_json::parse_remote_json(&text, "request JSON data")
        .map_err(|_| invalid("The request body must be valid JSON with unique safe fields."))
}

/// `decodeURIComponent`: `%XX` escapes decoded as UTF-8; a malformed escape or invalid UTF-8 fails.
fn decode_uri_component(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = value.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok().filter(|_| hex.bytes().all(|b| b.is_ascii_hexdigit()))?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `readAttachmentUploadBody` (revision 50): the JSON envelope, or one picture's raw bytes with
/// its name in `Aiden-Attachment-Name`, turned into the same envelope so the upload service
/// validates both alike. Returns `(body, raw)`; a raw upload needs `attachments:raw`, which the
/// caller checks once the device is known.
pub(crate) async fn read_attachment_upload_body(request: &mut Request) -> HostResult<(Value, bool)> {
    const MAX_IMAGE_BYTES: usize = aiden_shared::attachment_contract::MAX_INLINE_IMAGE_BYTES as usize;
    const MAX_ENCODED_ATTACHMENT_NAME: usize = 2_048;
    let content_type = header_value(request, "content-type").unwrap_or_default().to_ascii_lowercase();
    let mime = content_type.split(';').next().unwrap_or_default().trim().to_owned();
    if !aiden_remote_proto::fixture::RAW_UPLOAD_MIME_TYPES.contains(&mime.as_str()) {
        let body = read_json_body(request, aiden_remote_host::attachments::MAX_ATTACHMENT_REQUEST_BYTES).await?;
        return Ok((body, false));
    }
    let picture_too_large = || HostError::service(ErrorCode::PayloadTooLarge, "The picture is too large.", 413);
    let declared = header_value(request, "content-length").unwrap_or_default().to_owned();
    if declared.is_empty() || declared.len() > 10 || !declared.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HostError::service(
            ErrorCode::InvalidRequest,
            "A picture upload needs its exact Content-Length.",
            411,
        ));
    }
    let declared_bytes: u64 = declared.parse().unwrap_or(u64::MAX);
    if declared_bytes > MAX_IMAGE_BYTES as u64 {
        return Err(picture_too_large());
    }
    if declared_bytes == 0 {
        return Err(invalid("The request body is required."));
    }
    let name = header_value(request, "aiden-attachment-name")
        .filter(|encoded| !encoded.is_empty() && encoded.chars().count() <= MAX_ENCODED_ATTACHMENT_NAME)
        .and_then(decode_uri_component)
        .ok_or_else(|| invalid("Aiden-Attachment-Name is required and must be the percent-encoded UTF-8 file name."))?;
    let bytes = request.body.read(MAX_IMAGE_BYTES).await.map_err(|error| match error.code() {
        Some(ErrorCode::PayloadTooLarge) => picture_too_large(),
        _ => error,
    })?;
    if bytes.len() as u64 != declared_bytes {
        return Err(invalid("The picture upload ended early."));
    }
    let mut body = Object::new();
    body.insert("name", name.into());
    body.insert("mimeType", mime.into());
    body.insert("kind", "image".into());
    body.insert("data", base64::engine::general_purpose::STANDARD.encode(bytes).into());
    Ok((Value::Object(body), true))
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

pub(crate) fn strict_query_params(query: &str, allowed: &[&str], message: &str) -> HostResult<Vec<(String, String)>> {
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

/// `AIDEN_REMOTE_CONTEXT_MODEL_ID`: the characters a provider or model id uses on the wire
/// (`org/model:tag@version`, `custom:local`), whether sent literally or encoded.
fn is_context_model_id(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'.' | b'_' | b'~' | b':' | b'@' | b'/' | b'!' | b'$' | b'(' | b')' | b'*' | b',' | b';' | b'-'
                )
        })
}

/// `chatContextQuery(query)`: no query prices the chat's own model; otherwise exactly one
/// `providerId` and one `modelId`.
fn chat_context_query(query: &str) -> HostResult<Option<(String, String)>> {
    if query.is_empty() {
        return Ok(None);
    }
    let invalid_query = || invalid("The chat context query is invalid.");
    let params = url_search_params(query);
    if params.len() != 2 {
        return Err(invalid_query());
    }
    let one = |key: &str| {
        let found: Vec<&String> = params.iter().filter(|(name, _)| name == key).map(|(_, value)| value).collect();
        match found.as_slice() {
            [value] => Some((*value).clone()),
            _ => None,
        }
    };
    let (Some(provider_id), Some(model_id)) = (one("providerId"), one("modelId")) else {
        return Err(invalid_query());
    };
    if !is_context_model_id(&provider_id) || !is_context_model_id(&model_id) {
        return Err(invalid_query());
    }
    Ok(Some((provider_id, model_id)))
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
/// `hostFeedCursor(request, query)`: `?after=` or `Last-Event-ID` (they must agree), a visible
/// ASCII token of at most 128 bytes; empty means "from a snapshot".
fn host_feed_cursor(request: &Request, query: &str) -> HostResult<Option<String>> {
    let refused = || invalid("The feed cursor is invalid.");
    let after = if query.is_empty() {
        None
    } else {
        let raw = query.strip_prefix("after=").filter(|raw| !raw.contains('&')).ok_or_else(refused)?;
        Some(http::decode_uri_component(raw).ok_or_else(refused)?)
    };
    if request.headers.count("last-event-id") > 1 {
        return Err(invalid("Last-Event-ID is invalid."));
    }
    let last_event_id = header_value(request, "last-event-id").map(str::to_owned);
    if let (Some(after), Some(last)) = (&after, &last_event_id)
        && after != last
    {
        return Err(invalid("Stream cursors disagree."));
    }
    match after.or(last_event_id) {
        None => Ok(None),
        Some(value) if value.is_empty() => Ok(None),
        Some(value) if value.len() <= 128 && value.bytes().all(|b| (0x21..=0x7e).contains(&b)) => Ok(Some(value)),
        Some(_) => Err(refused()),
    }
}

/// `MAX_FILE_REQUEST_BODY_BYTES`: the workspace file write body limit (6 MiB).
const MAX_FILE_REQUEST_BODY_BYTES: usize = 6 * 1_048_576;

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

/// `requireChatAccess(chats, device, chatId, access, resource)`: the chat is one this host serves,
/// and a Bot's chat also needs the device's Bot grants and the main-owned Bot policy. Failures
/// never say which of these refused.
pub(crate) async fn require_chat_access(
    chats: &ChatService,
    device: &Device,
    chat_id: &str,
    access: ChatAccess,
    resource: &str,
) -> HostResult<Classification> {
    let classification = chats.classify(chat_id).map_err(|_| unavailable_resource(resource))?;
    if let Some(bot_id) = &classification.bot_id {
        let granted =
            device.has(Capability::BotRead) && (access == ChatAccess::Read || device.has(Capability::BotWrite));
        let request = RetainedBotChatRequest {
            device_id: device.id.clone(),
            chat_id: chat_id.to_owned(),
            bot_id: bot_id.clone(),
            access,
            // A desktop controller reading host-wide sees Bot chats as the host owner does.
            // Writes and every other caller keep the device audience.
            host_owner: access == ChatAccess::Read && device.has(Capability::HostEvents),
        };
        if !granted || !chats.authorize_retained_bot_chat(request).await {
            return Err(unavailable_resource(resource));
        }
    }
    Ok(classification)
}

/// `runChatMutation`'s admission: write access, then (for a Bot's chat) the Bot's mutation lane
/// and the same checks again inside it. The effect runs while the returned guard lives. Read the
/// request body before this: a stalled upload must not hold a Bot's lane.
pub(crate) async fn begin_chat_mutation(
    chats: &ChatService,
    device: &Device,
    chat_id: &str,
    resource: &str,
) -> HostResult<ChatMutationGuard> {
    let expected = require_chat_access(chats, device, chat_id, ChatAccess::Write, resource).await?;
    chats.begin_mutation(&device.id, chat_id, &expected).await.map_err(|_| unavailable_resource(resource))
}

/// A run control's chat access check: write intent, on the run's chat.
fn run_chat_access(
    chats: Arc<ChatService>,
    device: &Device,
    resource: &'static str,
) -> aiden_remote_host::host_runs::RunChatAccess {
    let device = device.clone();
    Arc::new(move |chat_id: &str| {
        let (chats, device, chat_id) = (Arc::clone(&chats), device.clone(), chat_id.to_owned());
        Box::pin(async move {
            require_chat_access(&chats, &device, &chat_id, ChatAccess::Write, resource).await.map(|_| ())
        })
    })
}

/// `requirePhoneRunGrant(device, capability)`: desktops always pass; a phone needs the inner grant.
fn require_phone_run_grant(device: &Device, capability: Capability) -> HostResult<()> {
    if device.is_desktop() || device.has(capability) { Ok(()) } else { Err(devices::capability_denied()) }
}

/// `streamApprovalProjection`: the cards this device asked for (`schedule:cards` + `schedule:read`,
/// `approval:cards`, and `approval:plain-words` inside them).
fn stream_approval_projection(device: &Device) -> aiden_remote_host::streams::ApprovalProjection {
    let card = device.has(Capability::ApprovalCards);
    aiden_remote_host::streams::ApprovalProjection {
        schedule_card: device.has(Capability::ScheduleCards) && device.has(Capability::ScheduleRead),
        card,
        plain_words: card && device.has(Capability::ApprovalPlainWords),
    }
}

/// `AidenRemoteHostRunDevice` from an authenticated device.
fn run_device(device: &Device) -> aiden_remote_host::host_runs::RunDevice {
    aiden_remote_host::host_runs::RunDevice {
        id: device.id.clone(),
        capabilities: device.capabilities.clone(),
        device_type: Some(device.device_type.as_str().to_owned()),
    }
}

/// `^[A-Za-z0-9._:-]{1,64}$` (`aiden-progress-epoch`).
fn progress_epoch(value: &str) -> HostResult<String> {
    let valid = (1..=64).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'));
    if valid { Ok(value.to_owned()) } else { Err(invalid("The progress epoch is invalid.")) }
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

fn label_param_ok(label: RouteLabel, name: &str, value: &str) -> bool {
    match label {
        RouteLabel::Workspace | RouteLabel::WorkspaceArtifacts => is_workspace_id(value),
        RouteLabel::WorkspaceArtifactDocument => {
            if name == "artifactId" {
                crate::workspace_artifacts::is_aiden_remote_workspace_artifact_id(value)
            } else {
                is_workspace_id(value)
            }
        }
        // Visual ids may be twice as long as every other identifier.
        RouteLabel::ChatVisualDocument if name == "visualId" => {
            (1..=256).contains(&value.len())
                && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        }
        _ => is_safe_id(value),
    }
}

/// `hasBody(request)` with the empty-object requirement for retry/detach/workflow-resume.
async fn optional_empty_body(request: &mut Request) -> HostResult<()> {
    let has_body = header_value(request, "content-type").is_some()
        || header_value(request, "content-length").is_some_and(|value| value != "0")
        || header_value(request, "transfer-encoding").is_some();
    if !has_body {
        return Ok(());
    }
    let body = read_json_body(request, 64).await?;
    require_empty_object(&body)
}

/// A single free-text field (`instruction`, `reply`) for the agent controls: one exact key, a
/// visible string, no control or bidi characters (the TS shared text guard).
fn agent_text(body: &Value, key: &str, maximum: usize) -> HostResult<String> {
    let bad = || invalid("The agent request is invalid.");
    let record = body.as_object().ok_or_else(bad)?;
    if record.len() != 1 {
        return Err(bad());
    }
    let text = record.get(key).and_then(Value::as_str).ok_or_else(bad)?;
    if text.chars().count() > maximum || !text.chars().any(|c| !c.is_whitespace()) {
        return Err(bad());
    }
    let guarded = |c: char| {
        !matches!(c,
            '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2060}'
        ) && (c == '\n' || c == '\t' || !c.is_control())
    };
    if !text.chars().all(guarded) {
        return Err(bad());
    }
    Ok(text.to_owned())
}

/// `sourceIdentity(request, tailscale)`: the LAN address, or the identity tailscaled sets.
fn pairing_request_source(request: &Request) -> String {
    if request.tailscale {
        if let Some(forwarded) = header_value(request, "x-forwarded-for").and_then(|value| value.rsplit(',').next()) {
            let forwarded = forwarded.trim();
            if (2..=45).contains(&forwarded.len())
                && forwarded.bytes().all(|b| b.is_ascii_hexdigit() || matches!(b, b':' | b'.'))
            {
                return format!("tailscale:{forwarded}");
            }
        }
        if let Some(login) = header_value(request, "tailscale-user-login") {
            let login = login.trim();
            if (1..=128).contains(&login.len()) && login.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
                return format!("tailscale-user:{login}");
            }
        }
    }
    request.peer.map_or_else(|| "unknown".to_owned(), source_identity)
}

fn pairing_request_created(created: &aiden_remote_host::pairing_requests::PairingRequestCreated) -> Value {
    aiden_json::json!({
        "requestId": created.request_id.as_str(),
        "pollSecret": created.poll_secret.as_str(),
        "expiresAt": created.expires_at.as_str(),
        "hostCommitment": created.host_commitment.as_str(),
    })
}

fn pairing_request_status(status: &aiden_remote_host::pairing_requests::PairingRequestStatus) -> Value {
    let mut out = Object::new();
    out.insert("requestId", status.request_id.as_str().into());
    out.insert("state", status.state.as_str().into());
    out.insert("expiresAt", status.expires_at.as_str().into());
    if let Some(envelope) = &status.envelope
        && let Ok(value) = aiden_json::to_value(envelope)
    {
        out.insert("envelope", value);
    }
    Value::Object(out)
}

fn pairing_request_decision(result: &aiden_remote_host::pairing_requests::PairingRequestDecisionResult) -> Value {
    let mut out = Object::new();
    out.insert("requestId", result.request_id.as_str().into());
    out.insert("state", result.state.as_str().into());
    if result.failed {
        out.insert("failed", true.into());
    }
    Value::Object(out)
}

/// An SSE reply over a finite frame list (a feed that ends after its snapshot).
fn sse_frames_reply(frames: Vec<(u64, Value)>) -> Reply {
    let mut body = String::new();
    for (id, event) in frames {
        body.push_str(&format!("id: {id}\ndata: {}\n\n", aiden_json::to_string(&event)));
    }
    let mut headers = crate::sse::sse_headers();
    headers.push(("content-length".into(), body.len().to_string()));
    Reply { status: 200, headers, body: ReplyBody::Full(body.into_bytes()) }
}

/// `requiredHeader(request, "idempotency-key", /^[\x21-\x7e]{16,128}$/)`.
fn management_key(request: &Request) -> HostResult<String> {
    match header_value(request, "idempotency-key") {
        Some(value) if (16..=128).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b)) => {
            Ok(value.to_owned())
        }
        _ => Err(invalid("Idempotency-Key is required and invalid.")),
    }
}

/// `browserQuery(query)`: exactly one opaque `location`, optionally one opaque `cursor`.
fn browser_query(query: &str) -> HostResult<(String, Option<String>)> {
    let bad = || invalid("The folder-browser query is invalid.");
    let mut location: Option<String> = None;
    let mut cursor: Option<String> = None;
    for component in query.split('&') {
        let (key, value) = component.split_once('=').ok_or_else(bad)?;
        if key.is_empty() || (key != "location" && key != "cursor") {
            return Err(bad());
        }
        let slot = if key == "location" { &mut location } else { &mut cursor };
        if slot.is_some() {
            return Err(bad());
        }
        *slot = Some(value.to_owned());
    }
    let location = location.ok_or_else(bad)?;
    let opaque = |value: &str, prefix: &str| {
        value.len() == prefix.len() + 43
            && value.starts_with(prefix)
            && value[prefix.len()..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    if !opaque(&location, "loc_") || cursor.as_ref().is_some_and(|cursor| !opaque(cursor, "cur_")) {
        return Err(bad());
    }
    Ok((location, cursor))
}

/// `selectionLocation(body)`: exactly `{ location }` with an opaque location.
fn selection_location(body: &Value) -> HostResult<String> {
    let bad = || invalid("The folder selection request is invalid.");
    let record = body.as_object().ok_or_else(bad)?;
    if record.len() != 1 {
        return Err(bad());
    }
    let location = record.get("location").and_then(Value::as_str).ok_or_else(bad)?;
    if location.len() != 47
        || !location.starts_with("loc_")
        || !location[4..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(bad());
    }
    Ok(location.to_owned())
}

/// The files page query: empty (the index), or `tree=1` with optional directory and cursor.
fn files_tree_query(query: &str) -> HostResult<Option<(Option<String>, Option<String>)>> {
    if query.is_empty() {
        return Ok(None);
    }
    let bad = || invalid("The file page request is invalid.");
    let params = url_search_params(query);
    let mut tree: Option<String> = None;
    let mut directory: Option<String> = None;
    let mut cursor: Option<String> = None;
    for (key, value) in &params {
        if params.iter().filter(|(k, _)| k == key).count() != 1 {
            return Err(bad());
        }
        match key.as_str() {
            "tree" => tree = Some(value.clone()),
            "directory" => directory = Some(value.clone()),
            "cursor" => cursor = Some(value.clone()),
            _ => return Err(bad()),
        }
    }
    let opaque = |value: &str, prefix: &str| {
        value.len() == prefix.len() + 43
            && value.starts_with(prefix)
            && value[prefix.len()..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    if tree.as_deref() != Some("1")
        || directory.as_ref().is_some_and(|value| !opaque(value, "file_"))
        || cursor.as_ref().is_some_and(|value| !opaque(value, "cur_"))
    {
        return Err(bad());
    }
    Ok(Some((directory, cursor)))
}

/// `chatAgentsQuery(query)`: no query, or exactly one safe `turnId`.
fn chat_agents_query(query: &str) -> HostResult<Option<String>> {
    if query.is_empty() {
        return Ok(None);
    }
    let bad = || invalid("The chat agent roster query is invalid.");
    let params = url_search_params(query);
    if params.len() != 1 || params[0].0 != "turnId" {
        return Err(bad());
    }
    let turn_id = &params[0].1;
    if !is_safe_id(turn_id) || turn_id.len() > 128 {
        return Err(bad());
    }
    Ok(Some(turn_id.clone()))
}

/// `progressEventsQuery(query)`: no query, or exactly one `after` cursor.
fn progress_after(query: &str) -> HostResult<u64> {
    let after = single_raw_query_value(query, "after", "The progress cursor is invalid.")?;
    let Some(value) = after else {
        return Ok(0);
    };
    let well_formed = value == "0"
        || ((1..=16).contains(&value.len()) && !value.starts_with('0') && value.bytes().all(|b| b.is_ascii_digit()));
    value
        .parse::<u64>()
        .ok()
        .filter(|_| well_formed)
        .filter(|n| *n <= aiden_remote_proto::MAX_SAFE_INTEGER)
        .ok_or_else(|| invalid("The progress cursor is invalid."))
}

/// `scheduledScriptsQuery(query)`: no query, or exactly one safe `workspaceId`.
fn scheduled_scripts_query(query: &str) -> HostResult<Option<String>> {
    let workspace = single_raw_query_value(query, "workspaceId", "The scheduled scripts query is invalid.")?;
    if workspace.as_ref().is_some_and(|id| !is_safe_id(id)) {
        return Err(invalid("The scheduled scripts query is invalid."));
    }
    Ok(workspace)
}

/// `scheduledNotificationsQuery(query)`: no query, or exactly one `since` cursor.
fn scheduled_notifications_query(query: &str) -> HostResult<String> {
    let since = single_raw_query_value(query, "since", "The scheduled notifications query is invalid.")?;
    let Some(since) = since else {
        return Ok(String::new());
    };
    let well_formed = since == "0"
        || ((1..=16).contains(&since.len()) && !since.starts_with('0') && since.bytes().all(|b| b.is_ascii_digit()));
    let within_safe_integer =
        since.parse::<u64>().ok().is_some_and(|value| value <= aiden_remote_proto::MAX_SAFE_INTEGER);
    if !well_formed || !within_safe_integer {
        return Err(invalid("The scheduled notifications query is invalid."));
    }
    Ok(since)
}

/// Runs synchronous device-service work off the server's async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| HostError::service(ErrorCode::InternalError, "The simulator request could not be completed.", 500))
}

/// Node's `upgrade` event: an `Upgrade` header that `Connection` names.
fn is_upgrade(headers: &http::HeaderPairs) -> bool {
    headers.get("upgrade").is_some()
        && headers
            .get("connection")
            .is_some_and(|value| value.split(',').any(|token| token.trim().eq_ignore_ascii_case("upgrade")))
}

impl Router {
    /// A router over `deps`.
    pub fn new(deps: RouterDeps) -> Self {
        Self {
            deps,
            extensions: RouterExtensions::default(),
            simulator_relays: Arc::new(crate::simulators::SimulatorRelayRegistry::default()),
        }
    }

    /// The router's live simulator relay registry (limits and cancellation).
    pub fn simulator_relays(&self) -> &Arc<crate::simulators::SimulatorRelayRegistry> {
        &self.simulator_relays
    }

    /// Closes every simulator relay a revoked device holds (`revokeDevice`).
    pub fn revoke_simulator_relays(&self, device_id: &str) -> usize {
        self.simulator_relays.close_for_client(device_id)
    }

    /// Closes every simulator relay one audience holds when its sharing turns off.
    pub fn close_simulator_relays_for_audience(&self, mobile: bool) -> usize {
        let audience = if mobile {
            crate::simulators::AidenRemoteSimulatorAudience::Mobile
        } else {
            crate::simulators::AidenRemoteSimulatorAudience::Desktop
        };
        self.simulator_relays.close_for_audience(audience)
    }

    /// Takes one of `client_id`'s relay slots. The relay ends by itself when the device is revoked,
    /// its audience's sharing turns off or the server stops, whoever asked for that.
    fn open_simulator_relay(
        &self,
        client_id: &str,
        audience: crate::simulators::AidenRemoteSimulatorAudience,
        relay: &Arc<dyn crate::simulators::AidenRemoteSimulatorRelay>,
    ) -> Result<(crate::simulators::RelayPermit, CancellationToken), crate::simulators::SimulatorRouteError> {
        let (permit, cancel) = self.simulator_relays.open(client_id, audience)?;
        let (devices, relay) = (Arc::clone(&self.deps.devices), Arc::clone(relay));
        let client_id = client_id.to_owned();
        let mobile = audience == crate::simulators::AidenRemoteSimulatorAudience::Mobile;
        crate::simulators::watch_relay(
            Arc::clone(&self.simulator_relays),
            permit.id(),
            cancel.clone(),
            self.deps.shutdown.clone(),
            move || devices.acquire(&client_id, false).is_ok() && relay.sharing(mobile),
        );
        Ok((permit, cancel))
    }

    /// Adds the v0.3 host surfaces.
    #[must_use]
    pub fn with_extensions(mut self, mut extensions: RouterExtensions) -> Self {
        // The desktop registers its real DeviceService when it starts; hosts that build their
        // RouterExtensions without naming the simulator relay still serve `/simulators*`.
        if extensions.simulators.is_none()
            && let Some(service) = aiden_devices::device_runtime::shared_device_service()
        {
            extensions.simulators = Some(Arc::new(crate::simulators::DeviceServiceSimulatorRelay { service }));
        }
        self.extensions = extensions;
        self
    }

    /// The dependencies (the server reads the shutdown token).
    pub fn deps(&self) -> &RouterDeps {
        &self.deps
    }

    /// The optional surfaces.
    pub(crate) fn extensions(&self) -> &RouterExtensions {
        &self.extensions
    }

    fn support(&self) -> HostSupport {
        HostSupport {
            stream_replay: self.deps.streams.is_some() && self.deps.chats.is_some(),
            bots: false,
            skills: self.deps.chats.as_ref().is_some_and(|chats| chats.supports_skills()),
            questions: self.deps.streams.as_ref().is_some_and(StreamService::supports_question_prompts),
        }
    }

    fn feature_support(&self) -> ServerFeatureSupport {
        let mut support = self.extensions.features.unwrap_or_else(|| support_from_deps(&self.deps));
        // TS `aidenRemoteServerFeatures`: connection requests are advertised by hosts whose
        // router dependencies carry a pairing-request service.
        support.pairing_requests = self.extensions.pairing_requests.is_some();
        // The v0.3 surfaces a host wires through `RouterExtensions` imply their feature tokens.
        support.tasks |= self.extensions.progress_port.is_some();
        support.agents |= self.extensions.progress.contains(&Capability::AgentsRead);
        support.runs |= self.extensions.host_runs.is_some();
        support.host_events |= self.extensions.host_feed.is_some() || self.extensions.host_feed_live.is_some();
        // TS `workspaceClone: dependencies.workspaces?.supportsClone === true`.
        support.workspace_clone |= self.extensions.workspaces.as_ref().is_some_and(|port| port.supports_clone());
        support.peer_routes |= self.extensions.peer_routes.is_some();
        // TS `speech: Boolean(dependencies.speech)`: gzip speech uploads only where `/speech` is served.
        support.speech |= self.extensions.speech.is_some();
        // TS `readAloud: Boolean(dependencies.readAloud)`: `tts-v1` only where Read Aloud is served.
        support.read_aloud |= self.extensions.read_aloud.is_some();
        // TS `mobileSimulators: Boolean(dependencies.simulators?.host("mobile"))`.
        support.mobile_simulators |=
            self.extensions.simulators.as_ref().is_some_and(|relay| relay.host_available(true));
        support.app_controls_enabled |= self.extensions.app_controls.is_some() && self.extensions.app_controls_enabled;
        let bots = &self.extensions.bots;
        support.bot_delete |= bots.bots.as_ref().is_some_and(|b| b.supports_delete());
        support.bot_presets |= bots.sessions.as_ref().is_some_and(|s| s.supports_presets());
        support.bot_sessions |= bots.sessions.is_some();
        support.bot_activity |= self.bot_activity_wired();
        support.bot_attachments |= bots.sessions.as_ref().is_some_and(|s| s.supports_attachments());
        support.bot_memory |= bots.sessions.as_ref().is_some_and(|s| s.supports_memory());
        support.bot_routines |= bots.sessions.as_ref().is_some_and(|s| s.supports_routines());
        support.bot_proactive |= bots.sessions.as_ref().is_some_and(|s| s.supports_proactive());
        support.bot_connection_requests |= bots.sessions.as_ref().is_some_and(|s| s.supports_connection_requests());
        support.spending |= bots.spending.is_some();
        support
    }

    /// `advertisedServerCapabilities(device)` with the v0.3 surfaces merged in.
    fn advertised_capabilities(&self, device: &Device) -> Vec<Capability> {
        let support = self.support();
        let mut out: Vec<Capability> = aiden_remote_proto::tokens::LEGACY_CAPABILITIES
            .iter()
            .copied()
            .filter(|c| self.extensions.all_legacy_capabilities || support.serves_legacy(*c))
            .collect();
        let bots = &self.extensions.bots;
        if device.accepts_bot && (support.bots || bots.bots.is_some() || bots.sessions.is_some()) {
            out.extend_from_slice(aiden_remote_proto::tokens::BOT_CAPABILITIES);
        }
        out.extend(
            OPT_IN_CAPABILITIES
                .iter()
                .copied()
                .filter(|capability| !devices::is_bot_opt_in(*capability) || device.accepts_bot)
                .filter(|capability| self.opt_in_served(*capability)),
        );
        // Live voice is a phone's call to this computer; paired computers have their own Live.
        if self.extensions.live_voice.is_some() && !device.is_desktop() {
            out.push(Capability::LiveVoice);
        }
        if device.accepts_progress {
            out.extend(support.progress());
            out.extend(self.extensions.progress.iter().copied());
            if self.extensions.app_controls.is_some() && self.extensions.app_controls_enabled {
                out.push(Capability::AppControlsRead);
                out.push(Capability::AppControlsRespond);
            }
        }
        // TS: paired computers that accept progress grants are offered the host grants this host
        // serves; phones are offered only the phone-scoped run subset (contract revision 24).
        if device.is_desktop() {
            if device.accepts_progress {
                out.extend(
                    aiden_remote_proto::tokens::HOST_CAPABILITIES
                        .iter()
                        .copied()
                        .filter(|capability| self.host_capability_supported(*capability)),
                );
            }
        } else {
            out.extend(
                aiden_remote_proto::tokens::HOST_CAPABILITIES
                    .iter()
                    .copied()
                    .filter(|capability| aiden_remote_host::state::document::is_phone_run(*capability))
                    .filter(|capability| self.host_capability_supported(*capability)),
            );
        }
        // Host-wide run and feed grants are desktop-only (`AIDEN_REMOTE_HOST_CAPABILITIES`).
        if !device.is_desktop() {
            out.retain(|capability| {
                !aiden_remote_proto::tokens::HOST_CAPABILITIES.contains(capability)
                    || aiden_remote_host::state::document::is_phone_run(*capability)
            });
        }
        // Simulator sharing: `simulators:control` for paired desktops, `simulators:mobile` for phones.
        if device.is_desktop() {
            if self.extensions.simulators.as_ref().is_some_and(|relay| relay.host_available(false)) {
                out.push(Capability::SimulatorsControl);
            }
        } else if self.extensions.simulators.as_ref().is_some_and(|relay| relay.host_available(true)) {
            out.push(Capability::SimulatorsMobile);
        }
        // A host may describe the same wired surface through two seams; each grant is offered once.
        let mut seen = std::collections::HashSet::new();
        out.retain(|capability| seen.insert(*capability));
        out
    }

    /// `servedDeviceCapabilities(device, capabilities)`: grants the device may hold, within what
    /// this host offers.
    fn served_capabilities(&self, device: &Device, capabilities: &[Capability]) -> Vec<Capability> {
        use aiden_remote_proto::tokens::PROGRESS_CAPABILITIES;
        let advertised: std::collections::BTreeSet<&'static str> =
            self.advertised_capabilities(device).into_iter().map(Capability::as_str).collect();
        if devices::receives_server_capabilities(device) {
            let mut served: Vec<Capability> =
                capabilities.iter().copied().filter(|c| advertised.contains(c.as_str())).collect();
            if !device.is_desktop() {
                served.retain(|capability| {
                    !aiden_remote_proto::tokens::HOST_CAPABILITIES.contains(capability)
                        || aiden_remote_host::state::document::is_phone_run(*capability)
                });
            }
            return served;
        }
        capabilities
            .iter()
            .copied()
            .filter(|c| !PROGRESS_CAPABILITIES.contains(c))
            .filter(|c| !devices::is_bot_opt_in(*c) || advertised.contains(c.as_str()))
            .collect()
    }

    /// `hostCapabilitySupported`: `host:events` while a host feed is wired; the run grants while
    /// host runs and chats are.
    fn host_capability_supported(&self, capability: Capability) -> bool {
        if capability == Capability::HostEvents {
            self.extensions.host_feed.is_some() || self.extensions.host_feed_live.is_some()
        } else {
            self.extensions.host_runs.is_some() && self.deps.chats.is_some()
        }
    }

    /// Whether the opt-in's group is `wired` on this host (`OPT_IN_CAPABILITY_GROUPS`).
    fn opt_in_served(&self, capability: Capability) -> bool {
        if self.extensions.opt_ins.contains(&capability) || self.support().opt_ins().contains(&capability) {
            return true;
        }
        let bots = &self.extensions.bots;
        let registry = |wired: fn(&dyn crate::bots::RemoteBotsHost) -> bool| {
            bots.bots.as_ref().is_some_and(|bots| wired(bots.as_ref()))
        };
        let sessions = |wired: fn(&dyn crate::bots::RemoteBotSessionHost) -> bool| {
            bots.sessions.as_ref().is_some_and(|sessions| wired(sessions.as_ref()))
        };
        let chats = |wired: fn(&ChatService) -> bool| self.deps.chats.as_ref().is_some_and(|chats| wired(chats));
        let approvals = self.deps.streams.is_some() || self.extensions.host_runs.is_some();
        match capability {
            Capability::BotCards | Capability::BotMemoryText => bots.sessions.is_some(),
            Capability::BotActivity => self.bot_activity_wired(),
            Capability::BotMessaging => registry(|bots| bots.supports_bot_messaging()),
            Capability::BotAllowed => bots.allowed.is_some(),
            Capability::BotPlans => sessions(|s| s.supports_plans()),
            Capability::BotAccessRequests => sessions(|s| s.supports_access_requests()),
            Capability::BotHandoffs | Capability::BotHandoffNotes | Capability::BotHandoffOnMac => {
                sessions(|s| s.supports_handoffs())
            }
            Capability::BotImages => sessions(|s| s.supports_images()),
            Capability::BotRoutineModels => bots.routine_models.is_some(),
            Capability::BotPeers => self.bot_peers_wired(),
            Capability::BotNeedsYou => bots.needs_you.is_some() && bots.bots.is_some(),
            Capability::BotLastActive => bots.recency.is_some() && bots.bots.is_some(),
            Capability::BotOpenWork => bots.open_work.is_some(),
            Capability::BotWatches => bots.watches.is_some(),
            Capability::BotIssues => sessions(|s| s.supports_issues()),
            Capability::BotSettingsChanges => sessions(|s| s.supports_settings_changes()),
            Capability::BotSuggestions => sessions(|s| s.supports_suggestions()),
            Capability::BotTemplates => sessions(|s| s.supports_templates()),
            // Revision 39: a display opt-in for any device type; it never changes `canAllow`.
            Capability::ScheduleCards => approvals,
            // Revisions 61 and 69: typed cards also ride on Bot approvals.
            Capability::ApprovalCards | Capability::ApprovalPlainWords => approvals || bots.sessions.is_some(),
            Capability::ApprovalsSettings => self.extensions.approval_settings.is_some(),
            Capability::ChatJobs => self.extensions.background_jobs.is_some(),
            // Revision 50: raw picture uploads ride the chat and Bot upload routes.
            Capability::AttachmentsRaw => self.deps.chats.is_some() || sessions(|s| s.supports_attachments()),
            Capability::ChatNewWorktree => chats(ChatService::supports_new_worktrees),
            Capability::ChatContinueInNewChat => chats(ChatService::supports_continue_in_new_chat),
            Capability::ChatAgentSlider => chats(ChatService::supports_agent_slider),
            _ => false,
        }
    }

    /// Whether a capability is served by the v0.3 extensions (or a core verb).
    fn extension_serves(&self, capability: Capability) -> bool {
        self.opt_in_served(capability)
            || self.extensions.progress.contains(&capability)
            || (matches!(capability, Capability::AppControlsRead | Capability::AppControlsRespond)
                && self.extensions.app_controls.is_some()
                && self.extensions.app_controls_enabled)
            || (capability == Capability::SimulatorsControl
                && self.extensions.simulators.as_ref().is_some_and(|relay| relay.host_available(false)))
            || (capability == Capability::SimulatorsMobile
                && self.extensions.simulators.as_ref().is_some_and(|relay| relay.host_available(true)))
    }

    fn request_id(&self) -> String {
        let bytes = self.deps.random.bytes(18).unwrap_or_else(|_| vec![0; 18]);
        format!("req_{}", base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
    }

    /// Handles one request: never fails; errors become envelopes.
    pub async fn handle(&self, mut request: Request) -> Reply {
        if let Some(observer) = &self.extensions.on_request {
            observer(&request);
        }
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

    pub(crate) async fn authenticate(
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
        // Only mutations join the revocation drain. Simulator controls can wait minutes on a boot,
        // and a watch source inspection rechecks its own authority.
        let inspects_sources = path
            .strip_prefix("/bots/")
            .and_then(|rest| rest.strip_suffix("/watches/sources"))
            .is_some_and(|bot| !bot.is_empty() && !bot.contains('/'));
        let tracks =
            request.method != "GET" && path != "/simulators" && !path.starts_with("/simulators/") && !inspects_sources;
        ctx.authorization = Some(self.deps.devices.acquire(&device.id, tracks)?);
        let suffix: String = {
            let chars: Vec<char> = device.id.chars().collect();
            chars[chars.len().saturating_sub(8)..].iter().collect()
        };
        ctx.device_suffix = Some(suffix);
        Ok(device)
    }

    pub(crate) fn json(&self, request: &Request, status: u16, value: &Value) -> HostResult<Reply> {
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
        // Upgrades go to the simulator hub relay alone (`createAidenRemoteUpgradeHandler`): any other
        // target is refused before its credential is read, and the log names only the hub.
        let upgrade = is_upgrade(&request.headers);
        if upgrade {
            ctx.route = RouteLabel::SimulatorHub;
        }
        if request.headers.count("origin") > 0 {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                "Browser-origin requests are not accepted by Aiden Remote.",
                403,
            ));
        }
        let (path, query) = http::request_target(&request.target)?;
        if upgrade {
            if request.method != "GET" || !path.starts_with("/simulators/hub/") {
                return Err(HostError::service(ErrorCode::NotFound, "This Aiden Remote endpoint does not exist.", 404));
            }
        } else {
            *log_path = Some(path.clone());
        }
        if path == "/simulators" || path.starts_with("/simulators/") {
            return self.simulators_route(request, ctx, &path, &query).await;
        }
        if let Some(route) = crate::live_voice::live_voice_route(&path) {
            return self.live_voice_route(request, ctx, route, &path, &query).await;
        }
        if let Some(route) = crate::read_aloud::match_read_aloud_route(&request.method, &path) {
            return self.read_aloud_route(request, ctx, route, &path, &query).await;
        }
        if let Some(reply) = self.bot_routes(request, ctx, &path, &query).await? {
            return Ok(reply);
        }
        let not_exist = || HostError::service(ErrorCode::NotFound, "This Aiden Remote endpoint does not exist.", 404);
        let method = Method::parse(&request.method);
        let matched = method
            .and_then(|m| match_route(m, &path))
            .filter(|found| found.params.iter().all(|(name, value)| label_param_ok(found.spec.label, name, value)));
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
                    body.insert(
                        "pairingRequests",
                        self.extensions.pairing_requests.as_ref().is_some_and(|service| service.accepting()).into(),
                    );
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
                            !aiden_remote_proto::tokens::LEGACY_CAPABILITIES.contains(&c)
                                || self.extensions.all_legacy_capabilities
                                || support.serves_legacy(c)
                        })
                    });
                }
                self.json(request, 200, &result)
            }
            RouteLabel::PairingRequests | RouteLabel::PairingRequest | RouteLabel::PairingRequestReveal => {
                require_no_query(&query)?;
                ctx.route = label;
                let service = self.extensions.pairing_requests.as_ref().ok_or_else(endpoint_unavailable)?;
                let request_id = found.param("requestId");
                if label != RouteLabel::PairingRequests
                    && request_id.is_some_and(|id| {
                        !(1..=64).contains(&id.len())
                            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                    })
                {
                    return Err(endpoint_unavailable());
                }
                let secret = header_value(request, "aiden-pairing-secret").map(str::to_owned);
                match (label, request.method.as_str()) {
                    (RouteLabel::PairingRequests, "POST") => {
                        let body = read_json_body(request, 2_048).await?;
                        let context = aiden_remote_host::pairing_requests::PairingRequestContext {
                            source: pairing_request_source(request),
                            transport: if request.tailscale {
                                aiden_remote_host::pairing_requests::PairingRequestTransport::Tailscale
                            } else {
                                aiden_remote_host::pairing_requests::PairingRequestTransport::Lan
                            },
                        };
                        let created = service.create(&body, &context).await?;
                        self.json(request, 201, &pairing_request_created(&created))
                    }
                    (RouteLabel::PairingRequestReveal, "POST") => {
                        let body = read_json_body(request, 256).await?;
                        let host_nonce = service.reveal(request_id.unwrap_or_default(), secret.as_deref(), &body)?;
                        self.json(request, 200, &aiden_json::json!({ "hostNonce": host_nonce.as_str() }))
                    }
                    (RouteLabel::PairingRequest, "GET") => {
                        let status = service
                            .poll(request_id.unwrap_or_default(), secret.as_deref(), request.abort.clone())
                            .await?;
                        if request.abort.as_ref().is_some_and(|rx| *rx.borrow()) {
                            return Ok(http::empty_reply(204));
                        }
                        self.json(request, 200, &pairing_request_status(&status))
                    }
                    (RouteLabel::PairingRequest, "DELETE") => {
                        let result = service.cancel(request_id.unwrap_or_default(), secret.as_deref()).await?;
                        self.json(request, 200, &pairing_request_decision(&result))
                    }
                    _ => Err(endpoint_unavailable()),
                }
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
                let mut projection = self.server_projection(&device);
                if device.is_desktop()
                    && let Some(peer_routes) = self.extensions.peer_routes.as_ref()
                {
                    let routes = peer_routes().await?;
                    if let Some(body) = projection.as_object_mut() {
                        body.insert("peerRoutes", Value::Array(routes));
                    }
                }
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
                let advertised = self.advertised_capabilities(&device);
                let support = self.support();
                for capability in &accepts {
                    let host_grant = aiden_remote_proto::tokens::HOST_CAPABILITIES.contains(capability)
                        && (device.is_desktop() || aiden_remote_host::state::document::is_phone_run(*capability))
                        && self.host_capability_supported(*capability);
                    let live_grant = *capability == Capability::LiveVoice
                        && !device.is_desktop()
                        && self.extensions.live_voice.is_some();
                    // Computers and phones each hold their own simulator grant, so the other one is
                    // refused before its device learns whether this Mac has simulators.
                    let other_audience = match capability {
                        Capability::SimulatorsControl => !device.is_desktop(),
                        Capability::SimulatorsMobile => device.is_desktop(),
                        _ => false,
                    };
                    if host_grant || live_grant || (!other_audience && self.extension_serves(*capability)) {
                        // A wired v0.3 surface serves the grant the feature advertises.
                    } else if let Some(refusal) = negotiation_refusal(&device, *capability, support) {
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
                let served = self.served_capabilities(&negotiated, &updated);
                let list: Vec<Value> = served.iter().map(|c| Value::from(c.as_str())).collect();
                let mut body = Object::new();
                body.insert("capabilities", Value::Array(list));
                self.json(request, 200, &Value::Object(body))
            }
            RouteLabel::Workspaces if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let workspaces = self
                    .extensions
                    .workspace_read
                    .as_ref()
                    .or(self.deps.workspaces.as_ref())
                    .ok_or_else(endpoint_unavailable)?;
                let mut body = Object::new();
                body.insert("workspaces", Value::Array(workspaces.list()?));
                self.json(request, 200, &Value::Object(body))
            }
            RouteLabel::Workspace if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let workspaces = self
                    .extensions
                    .workspace_read
                    .as_ref()
                    .or(self.deps.workspaces.as_ref())
                    .ok_or_else(endpoint_unavailable)?;
                let workspace = workspaces.get(&first_param)?.ok_or_else(|| {
                    HostError::service(ErrorCode::NotFound, "This Aiden workspace no longer exists.", 404)
                })?;
                self.json(request, 200, &workspace)
            }
            RouteLabel::WorkspaceArtifacts if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let workspaces = self
                    .extensions
                    .workspace_read
                    .as_ref()
                    .or(self.deps.workspaces.as_ref())
                    .ok_or_else(endpoint_unavailable)?;
                let artifacts = self.extensions.workspace_artifacts.as_ref().ok_or_else(endpoint_unavailable)?;
                let _ = workspaces.get(&first_param)?.ok_or_else(|| {
                    HostError::service(ErrorCode::NotFound, "This Aiden workspace no longer exists.", 404)
                })?;
                let list = artifacts.list(&first_param).await?;
                self.json(request, 200, &list)
            }
            RouteLabel::WorkspaceArtifactDocument if request.method == "GET" => {
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let workspaces = self
                    .extensions
                    .workspace_read
                    .as_ref()
                    .or(self.deps.workspaces.as_ref())
                    .ok_or_else(endpoint_unavailable)?;
                let artifacts = self
                    .extensions
                    .workspace_artifacts
                    .as_ref()
                    .filter(|svc| svc.supports_documents())
                    .ok_or_else(endpoint_unavailable)?;
                let appearance = crate::workspace_artifacts::parse_visual_viewer_query(&query)
                    .map_err(|msg| HostError::service(ErrorCode::InvalidRequest, msg, 400))?;
                let _ = workspaces.get(&first_param)?.ok_or_else(|| {
                    HostError::service(ErrorCode::NotFound, "This Aiden workspace no longer exists.", 404)
                })?;
                let artifact_id = found.param("artifactId").unwrap_or_default();
                let document = artifacts.document(&first_param, artifact_id, appearance).await?;
                http::write_visual_document(&negotiation(request), &document)
            }
            RouteLabel::Workspaces if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::WorkspaceManage], &path).await?;
                let port = self.extensions.workspaces.as_ref().ok_or_else(endpoint_unavailable)?;
                let key = management_key(request)?;
                let cloning = body.get("mode").and_then(Value::as_str) == Some("clone");
                if cloning && (!device.is_desktop() || !device.has(Capability::WorkspaceBrowse)) {
                    return Err(HostError::service(
                        ErrorCode::CapabilityDenied,
                        "Cloning projects requires a paired computer with folder browsing access.",
                        403,
                    ));
                }
                let never = || false;
                let aborted: &(dyn Fn() -> bool + Send + Sync) = request.aborted.as_deref().unwrap_or(&never);
                let result = port.create(&device.id, &key, &body, aborted).await?;
                self.json(request, 201, &result)
            }
            RouteLabel::Workspace if request.method == "PATCH" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                self.authenticate(request, ctx, &[Capability::WorkspaceManage], &path).await?;
                let port = self.extensions.workspaces.as_ref().ok_or_else(endpoint_unavailable)?;
                let revision = required_header(request, "if-match")?;
                let updated = port.update(&first_param, &revision, &body)?;
                self.json(request, 200, &updated)
            }
            RouteLabel::Workspace if request.method == "DELETE" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceManage], &path).await?;
                let port = self.extensions.workspaces.as_ref().ok_or_else(endpoint_unavailable)?;
                let revision = required_header(request, "if-match")?;
                port.remove(&first_param, &revision)?;
                Ok(http::empty_reply(204))
            }
            RouteLabel::WorkspaceBrowserRoots => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::WorkspaceBrowse], &path).await?;
                let port = self.extensions.workspace_browser.as_ref().ok_or_else(endpoint_unavailable)?;
                let roots = port.list_roots(&device.id)?;
                self.json(request, 200, &roots)
            }
            RouteLabel::WorkspaceBrowserChildren => {
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::WorkspaceBrowse], &path).await?;
                let port = self.extensions.workspace_browser.as_ref().ok_or_else(endpoint_unavailable)?;
                let (location, cursor) = browser_query(&query)?;
                let children = port.list_children(&device.id, &location, cursor.as_deref())?;
                self.json(request, 200, &children)
            }
            RouteLabel::WorkspaceBrowserSelection => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, 4_096).await?;
                let device = self.authenticate(request, ctx, &[Capability::WorkspaceBrowse], &path).await?;
                let port = self.extensions.workspace_browser.as_ref().ok_or_else(endpoint_unavailable)?;
                let location = selection_location(&body)?;
                let selection = port.create_selection(&device.id, &location)?;
                self.json(request, 201, &selection)
            }
            RouteLabel::WorkspaceFiles if request.method == "GET" => {
                ctx.route = label;
                let tree = files_tree_query(&query)?;
                let device = self.authenticate(request, ctx, &[Capability::FilesRead], &path).await?;
                let port = self.extensions.files.as_ref().ok_or_else(endpoint_unavailable)?;
                let page = match tree {
                    None => port.list(&device.id, &first_param)?,
                    Some((directory, cursor)) => {
                        port.children(&device.id, &first_param, directory.as_deref(), cursor.as_deref())?
                    }
                };
                self.json(request, 200, &page)
            }
            RouteLabel::WorkspaceFile if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::FilesRead], &path).await?;
                let port = self.extensions.files.as_ref().ok_or_else(endpoint_unavailable)?;
                let file_id = found.param("fileId").unwrap_or_default();
                let document = port.read(&device.id, &first_param, file_id)?;
                self.json(request, 200, &document)
            }
            RouteLabel::WorkspaceFile if request.method == "PUT" => {
                require_no_query(&query)?;
                ctx.route = label;
                // `MAX_FILE_REQUEST_BODY_BYTES`: a 5 MiB draft still fits once JSON-escaped.
                let body = read_json_body(request, MAX_FILE_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::FilesWrite], &path).await?;
                let port = self.extensions.files.as_ref().ok_or_else(endpoint_unavailable)?;
                let file_id = found.param("fileId").unwrap_or_default();
                let saved = port.write(&device.id, &first_param, file_id, &body)?;
                self.json(request, 200, &saved)
            }
            RouteLabel::WorkspaceGit => {
                ctx.route = label;
                let action = found.spec.template.rsplit('/').next().unwrap_or_default();
                // The OpenAPI grants: diff/compare/comparison-diff are `git:read` POSTs.
                let write = matches!(
                    (action, request.method.as_str()),
                    ("branches", "POST")
                        | ("checkout", "POST")
                        | ("commit", "POST")
                        | ("push", "POST")
                        | ("worktrees", "POST")
                        | ("managed-worktree", "DELETE")
                );
                let read = matches!(
                    (action, request.method.as_str()),
                    ("review", "GET")
                        | ("diff", "POST")
                        | ("compare", "POST")
                        | ("comparison-diff", "POST")
                        | ("branches", "GET")
                        | ("push-capability", "GET")
                        | ("worktrees", "GET")
                );
                if !(read || write) {
                    self.authenticate(request, ctx, &[], &path).await?;
                    return Err(endpoint_unavailable());
                }
                require_no_query(&query)?;
                let body = if request.method == "POST" || request.method == "DELETE" {
                    Some(read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?)
                } else {
                    None
                };
                let required = if write { Capability::GitWrite } else { Capability::GitRead };
                let device = self.authenticate(request, ctx, &[required], &path).await?;
                let port = self.extensions.git.as_ref().ok_or_else(endpoint_unavailable)?;
                if action == "managed-worktree" && request.method == "DELETE" {
                    let Some(body) = body.as_ref() else { return Err(endpoint_unavailable()) };
                    let revision = required_header(request, "if-match")?;
                    let key = management_key(request)?;
                    let deleted = port.delete_managed_worktree(&device.id, &first_param, &revision, &key, body).await?;
                    return self.json(request, 202, &deleted);
                }
                let value = match (action, request.method.as_str()) {
                    ("review", _) => port.review(&device.id, &first_param)?,
                    ("diff", _) => port.diff(&device.id, &first_param, body.as_ref().unwrap_or(&Value::Null))?,
                    ("branches", "GET") => port.branches(&device.id, &first_param)?,
                    ("push-capability", _) => port.push_capability(&device.id, &first_param)?,
                    ("compare", _) => port.compare(&device.id, &first_param, body.as_ref().unwrap_or(&Value::Null))?,
                    ("comparison-diff", _) => {
                        port.comparison_diff(&device.id, &first_param, body.as_ref().unwrap_or(&Value::Null))?
                    }
                    ("worktrees", "GET") => port.worktrees(&device.id, &first_param)?,
                    ("worktrees", "POST") => {
                        let Some(body) = body.as_ref() else { return Err(endpoint_unavailable()) };
                        let key = management_key(request)?;
                        let created = port.create_worktree(&device.id, &first_param, &key, body).await?;
                        return self.json(request, 202, &created);
                    }
                    ("branches", "POST") => {
                        let Some(body) = body.as_ref() else { return Err(endpoint_unavailable()) };
                        let key = management_key(request)?;
                        let created = port.create_branch(&device.id, &first_param, &key, body).await?;
                        return self.json(request, 202, &created);
                    }
                    ("checkout", "POST") => {
                        let Some(body) = body.as_ref() else { return Err(endpoint_unavailable()) };
                        let key = management_key(request)?;
                        let checked = port.checkout(&device.id, &first_param, &key, body).await?;
                        return self.json(request, 202, &checked);
                    }
                    ("commit", "POST") => {
                        let Some(body) = body.as_ref() else { return Err(endpoint_unavailable()) };
                        let key = management_key(request)?;
                        let committed = port.commit(&device.id, &first_param, &key, body).await?;
                        return self.json(request, 202, &committed);
                    }
                    ("push", "POST") => {
                        let Some(body) = body.as_ref() else { return Err(endpoint_unavailable()) };
                        let key = management_key(request)?;
                        let pushed = port.push(&device.id, &first_param, &key, body).await?;
                        return self.json(request, 202, &pushed);
                    }
                    _ => return Err(endpoint_unavailable()),
                };
                self.json(request, 200, &value)
            }
            RouteLabel::ScheduledTasks => self.scheduled_tasks(request, ctx, &query, &path, &found).await,
            RouteLabel::Speech => self.speech(request, ctx, &query, &path, &found).await,
            RouteLabel::ChatTasks => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let port = self.extensions.progress_port.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.accepts_progress || !device.has(Capability::TasksRead) {
                    return Err(devices::capability_denied());
                }
                let chats = self.chats()?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let snapshot = port.task_snapshot(&device.id, &first_param).await?.ok_or_else(endpoint_unavailable)?;
                self.json(request, 200, &snapshot)
            }
            RouteLabel::ChatAgents => {
                ctx.route = label;
                let turn_id = chat_agents_query(&query)?;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let port = self.extensions.progress_port.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.accepts_progress || !device.has(Capability::AgentsRead) {
                    return Err(devices::capability_denied());
                }
                let chats = self.chats()?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let roster = port
                    .agent_roster(&device.id, &first_param, turn_id.as_deref())?
                    .ok_or_else(endpoint_unavailable)?;
                self.json(request, 200, &roster)
            }
            RouteLabel::ChatAgentInterrupt => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let port = self.extensions.progress_port.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.accepts_progress || !device.has(Capability::AgentsRead) {
                    return Err(devices::capability_denied());
                }
                let chats = self.chats()?;
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
                let agent_id = found.param("agentId").unwrap_or_default();
                let roster =
                    port.interrupt_agent(&device.id, &first_param, agent_id)?.ok_or_else(endpoint_unavailable)?;
                self.json(request, 200, &roster)
            }
            RouteLabel::AppControls => {
                require_no_query(&query)?;
                ctx.route = label;
                let write = request.method == "POST";
                let device = self
                    .authenticate(
                        request,
                        ctx,
                        &[if write { Capability::AppControlsRespond } else { Capability::AppControlsRead }],
                        &path,
                    )
                    .await?;
                let port =
                    self.extensions.app_controls.as_ref().ok_or_else(|| {
                        HostError::service(ErrorCode::NotFound, "Chat controls are unavailable.", 404)
                    })?;
                let chats = self
                    .chats()
                    .map_err(|_| HostError::service(ErrorCode::NotFound, "Chat controls are unavailable.", 404))?;
                if !device.has(Capability::ChatRead) || !device.has(Capability::AppControlsRead) {
                    return Err(devices::capability_denied());
                }
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let panel_id = found.param("panelId").unwrap_or_default();
                let value = if write {
                    let body = read_json_body(request, 2_048).await?;
                    port.apply(&device.id, &first_param, panel_id, &body).await?
                } else {
                    port.get(&device.id, &first_param, panel_id)?
                };
                self.json(request, 200, &value)
            }
            RouteLabel::ChatAgentSteer
            | RouteLabel::ChatAgentRetry
            | RouteLabel::ChatAgentDetach
            | RouteLabel::ChatAgentDiscardWorktree => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let port = self.extensions.progress_port.clone().ok_or_else(endpoint_unavailable)?;
                let chats = self.chats()?;
                if !device.accepts_progress || !device.has(Capability::AgentsRead) {
                    return Err(devices::capability_denied());
                }
                if !device.has(Capability::AgentsControlV1) {
                    return Err(HostError::service(
                        ErrorCode::CapabilityDenied,
                        "This device does not have access to delegated agent controls.",
                        403,
                    ));
                }
                let chat_id = first_param.clone();
                let agent_id = found.param("agentId").unwrap_or_default().to_owned();
                let action = found.spec.template.rsplit('/').next().unwrap_or_default();
                let value = match action {
                    "steer" => {
                        let body = read_json_body(request, 16_384).await?;
                        let instruction = agent_text(&body, "instruction", 4_000)?;
                        let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                        port.steer_agent(&device.id, &chat_id, &agent_id, &instruction)?
                            .ok_or_else(endpoint_unavailable)?
                    }
                    "retry" => {
                        optional_empty_body(request).await?;
                        let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                        port.retry_agent(&device.id, &chat_id, &agent_id)?.ok_or_else(endpoint_unavailable)?
                    }
                    "detach" => {
                        optional_empty_body(request).await?;
                        if !device.has(Capability::AgentsBackgroundV1) {
                            return Err(HostError::service(
                                ErrorCode::CapabilityDenied,
                                "Detaching an agent to the background requires agents:background-v1.",
                                403,
                            ));
                        }
                        let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                        port.detach_agent(&device.id, &chat_id, &agent_id)?.ok_or_else(endpoint_unavailable)?
                    }
                    _ => {
                        let body = read_json_body(request, 256).await?;
                        let confirmed = body.get("confirmed").and_then(Value::as_bool) == Some(true)
                            && body.as_object().is_some_and(|record| record.len() == 1);
                        if !confirmed {
                            return Err(invalid("The discard-worktree request is invalid."));
                        }
                        if !device.has(Capability::AgentsWorktrees) {
                            return Err(HostError::service(
                                ErrorCode::CapabilityDenied,
                                "Discarding a worktree requires agents:worktrees.",
                                403,
                            ));
                        }
                        let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                        port.discard_agent_worktree(&device.id, &chat_id, &agent_id, true)?
                            .ok_or_else(endpoint_unavailable)?
                    }
                };
                self.json(request, 200, &value)
            }
            RouteLabel::ChatAgentQuestionAnswer => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let port = self.extensions.progress_port.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.accepts_progress || !device.has(Capability::AgentsRead) {
                    return Err(devices::capability_denied());
                }
                if !device.has(Capability::AgentsQuestionsV1) {
                    return Err(HostError::service(
                        ErrorCode::CapabilityDenied,
                        "This device does not have access to delegated agent questions.",
                        403,
                    ));
                }
                let body = read_json_body(request, 16_384).await?;
                let reply = agent_text(&body, "reply", 4_000)?;
                let chat_id = first_param.clone();
                let agent_id = found.param("agentId").unwrap_or_default();
                let question_id = found.param("questionId").unwrap_or_default();
                let chats = self.chats()?;
                let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                let value = port
                    .answer_agent_question(&device.id, &chat_id, agent_id, question_id, &Value::from(reply))?
                    .ok_or_else(endpoint_unavailable)?;
                self.json(request, 200, &value)
            }
            RouteLabel::ChatWorkflowResume => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let port = self.extensions.progress_port.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.accepts_progress || !device.has(Capability::AgentsRead) {
                    return Err(devices::capability_denied());
                }
                if !device.has(Capability::AgentsWorkflowResumeV1) {
                    return Err(HostError::service(
                        ErrorCode::CapabilityDenied,
                        "This device does not have access to workflow resume.",
                        403,
                    ));
                }
                optional_empty_body(request).await?;
                let chat_id = first_param.clone();
                let workflow_id = found.param("workflowId").unwrap_or_default();
                let chats = self.chats()?;
                let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                let value =
                    port.resume_workflow(&device.id, &chat_id, workflow_id)?.ok_or_else(endpoint_unavailable)?;
                self.json(request, 200, &value)
            }
            RouteLabel::ChatProgressEvents => {
                ctx.route = label;
                let after = progress_after(&query)?;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let port = self.extensions.progress_port.as_ref().ok_or_else(endpoint_unavailable)?;
                let chats = self.chats()?;
                let can_tasks = device.accepts_progress && device.has(Capability::TasksRead);
                // A host that does not serve the roster (`agents:read`) never passes the grant on.
                let can_agents = device.accepts_progress
                    && device.has(Capability::AgentsRead)
                    && self.extensions.progress.contains(&Capability::AgentsRead);
                let can_controls = match self.extensions.app_controls.as_ref() {
                    Some(controls) if device.accepts_progress && device.has(Capability::AppControlsRead) => {
                        controls.enabled().await
                    }
                    _ => false,
                };
                let chat = require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let can_controls = can_controls && chat.bot_id.is_none();
                if !can_tasks && !can_agents && !can_controls {
                    return Err(if device.accepts_progress {
                        HostError::service(
                            ErrorCode::NotFound,
                            "This progress capability is unavailable on this Aiden installation.",
                            404,
                        )
                    } else {
                        devices::capability_denied()
                    });
                }
                let epoch = match header_value(request, "aiden-progress-epoch") {
                    Some(value) => Some(progress_epoch(value)?),
                    None => None,
                };
                let mut grants: Vec<Capability> = Vec::new();
                if can_controls {
                    grants.push(Capability::AppControlsRead);
                }
                if can_tasks {
                    grants.push(Capability::TasksRead);
                }
                if can_agents {
                    grants.push(Capability::AgentsRead);
                    for capability in [
                        Capability::AgentsWorktrees,
                        Capability::AgentsBackgroundV1,
                        Capability::AgentsQuestionsV1,
                        Capability::AgentsAcceptanceV1,
                        Capability::AgentsCustomV1,
                        Capability::AgentsUsageV1,
                        Capability::AgentsWatchdogV1,
                        Capability::AgentsWorkflowsV1,
                    ] {
                        if device.has(capability) {
                            grants.push(capability);
                        }
                    }
                    if device.has(Capability::AgentsWorkflowsV1) && device.has(Capability::AgentsWorkflowResumeV1) {
                        grants.push(Capability::AgentsWorkflowResumeV1);
                    }
                }
                if let Some(cursor) =
                    port.open_stream(&device.id, &first_param, &grants, after, epoch.as_deref()).await?
                {
                    return Ok(crate::progress_events_sse::open_progress_sse(
                        cursor,
                        self.deps.sse,
                        self.deps.shutdown.child_token(),
                    ));
                }
                let frames = port.events(&device.id, &first_param, after, &grants)?;
                Ok(sse_frames_reply(frames))
            }
            RouteLabel::ApprovalSettings => {
                require_no_query(&query)?;
                ctx.route = label;
                let template = found.spec.template;
                let method = request.method.clone();
                let (write, allowed) = match (template, method.as_str()) {
                    ("/approvals/mode", "GET") => (false, true),
                    ("/approvals/mode", "PUT") => (true, true),
                    ("/approvals/rules", "GET") => (false, true),
                    ("/approvals/rules", "POST") => (true, true),
                    ("/approvals/rules/picker", "GET") => (false, true),
                    ("/approvals/rules/change", "POST") => (true, true),
                    ("/approvals/rules/remove", "POST") => (true, true),
                    _ => (false, false),
                };
                if !allowed {
                    self.authenticate(request, ctx, &[], &path).await?;
                    return Err(endpoint_unavailable());
                }
                let body = if write { Some(read_json_body(request, 8_192).await?) } else { None };
                let device = self.authenticate(request, ctx, &[Capability::ApprovalRespond], &path).await?;
                let port = self.extensions.approval_settings.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.has(Capability::ApprovalsSettings) {
                    return Err(devices::capability_denied());
                }
                let body = body.unwrap_or(Value::Null);
                let value = match (template, write) {
                    ("/approvals/mode", false) => port.mode().await?,
                    ("/approvals/mode", true) => port.set_mode(&body).await?,
                    ("/approvals/rules", false) => port.rules().await?,
                    ("/approvals/rules", true) => port.add_rule(&body).await?,
                    ("/approvals/rules/picker", _) => port.picker().await?,
                    ("/approvals/rules/change", _) => port.change_rule(&body).await?,
                    ("/approvals/rules/remove", _) => port.remove_rule(&body).await?,
                    _ => return Err(endpoint_unavailable()),
                };
                self.json(request, 200, &value)
            }
            RouteLabel::HostEvents => {
                ctx.route = label;
                let cursor = host_feed_cursor(request, &query)?;
                let device = self.authenticate(request, ctx, &[Capability::HostEvents], &path).await?;
                // Phones never read the Mac's host feed, even holding the grant.
                if !device.is_desktop() {
                    return Err(devices::capability_denied());
                }
                if let Some(service) = self.extensions.host_feed_live.clone() {
                    let fed_device = aiden_remote_host::host_feed::HostFeedDevice {
                        id: device.id.clone(),
                        bot_visible: device.has(Capability::BotRead),
                        observer: device.has(Capability::RunsObserve),
                        bot_handoffs: self.holds_bot_handoffs(&device),
                    };
                    let devices = Arc::clone(&self.deps.devices);
                    let device_id = device.id.clone();
                    let admit = Box::new(move || devices.acquire(&device_id, false).map(drop));
                    return crate::sse::open_host_feed_sse(
                        service,
                        fed_device,
                        cursor,
                        admit,
                        self.deps.shutdown.clone(),
                    )
                    .await;
                }
                let port = self.extensions.host_feed.as_ref().ok_or_else(endpoint_unavailable)?;
                let frames = port.open(&device.id, self.holds_bot_handoffs(&device), cursor.as_deref())?;
                // The feed re-checks the authorization fence after its opening read: a revocation
                // that won while the feed was opening refuses the subscription.
                self.deps.devices.acquire(&device.id, false)?;
                Ok(sse_frames_reply(frames))
            }
            RouteLabel::ChatCurrentRunEvents => {
                ctx.route = label;
                let after = stream_after(request, &query)?;
                let device = self.authenticate(request, ctx, &[Capability::RunsObserve], &path).await?;
                require_phone_run_grant(&device, Capability::ChatRead)?;
                let port = self.extensions.host_runs.as_ref().ok_or_else(endpoint_unavailable)?;
                if after != 0 {
                    return Err(invalid("Resume a run through its run ID."));
                }
                let chats = self.chats()?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "stream").await?;
                let run_id = port.current_run_id(&first_param)?;
                let checkpoint = header_value(request, "aiden-run-checkpoint") == Some("1");
                let cursor = port.open_events(&run_device(&device), &run_id, 0, checkpoint)?;
                // `admitDevice`: a revocation that won while the stream registered refuses it.
                self.deps.devices.acquire(&device.id, false)?;
                Ok(crate::run_events::open_run_sse(
                    cursor,
                    port.epoch(),
                    self.deps.sse,
                    self.deps.shutdown.child_token(),
                ))
            }
            RouteLabel::RunEvents => {
                ctx.route = label;
                let after = stream_after(request, &query)?;
                let device = self.authenticate(request, ctx, &[Capability::RunsObserve], &path).await?;
                require_phone_run_grant(&device, Capability::ChatRead)?;
                let port = self.extensions.host_runs.as_ref().ok_or_else(endpoint_unavailable)?;
                let chats = self.chats()?;
                let chat_id = port.chat_id_for_run(&first_param)?;
                require_chat_access(chats, &device, &chat_id, ChatAccess::Read, "stream").await?;
                let checkpoint = header_value(request, "aiden-run-checkpoint") == Some("1");
                let cursor = port.open_events(&run_device(&device), &first_param, after, checkpoint)?;
                self.deps.devices.acquire(&device.id, false)?;
                Ok(crate::run_events::open_run_sse(
                    cursor,
                    port.epoch(),
                    self.deps.sse,
                    self.deps.shutdown.child_token(),
                ))
            }
            RouteLabel::RunCancel
            | RouteLabel::RunApprovalRespond
            | RouteLabel::RunQuestionRespond
            | RouteLabel::RunInputs => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::RunsControl], &path).await?;
                let phone_grant = match label {
                    RouteLabel::RunApprovalRespond => Capability::ApprovalRespond,
                    RouteLabel::RunQuestionRespond => Capability::QuestionsRespond,
                    _ => Capability::ChatWrite,
                };
                require_phone_run_grant(&device, phone_grant)?;
                let key = management_key(request)?;
                let port = self.extensions.host_runs.as_ref().ok_or_else(endpoint_unavailable)?;
                let chats = Arc::clone(self.chats()?);
                let resource = match label {
                    RouteLabel::RunApprovalRespond => "approval",
                    RouteLabel::RunQuestionRespond => "question",
                    _ => "stream",
                };
                let access = run_chat_access(Arc::clone(&chats), &device, resource);
                match label {
                    RouteLabel::RunCancel => {
                        require_empty_object(&body)?;
                        let value = port.cancel(&device.id, &first_param, &key, access).await?;
                        self.json(request, 202, &value)
                    }
                    RouteLabel::RunInputs => {
                        let value = port.submit_input(&device.id, &first_param, &body, &key, access).await?;
                        self.json(request, 200, &value)
                    }
                    RouteLabel::RunApprovalRespond => {
                        let approval_id = found.param("approvalId").unwrap_or_default();
                        let value = port
                            .respond_approval(
                                &run_device(&device),
                                &first_param,
                                approval_id,
                                &body,
                                &key,
                                access,
                                !device.is_desktop(),
                            )
                            .await?;
                        self.json(request, 200, &value)
                    }
                    _ => {
                        let prompt_id = found.param("promptId").unwrap_or_default();
                        let value =
                            port.respond_question(&device.id, &first_param, prompt_id, &body, &key, access).await?;
                        self.json(request, 200, &value)
                    }
                }
            }
            RouteLabel::Providers => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::WorkspaceManage], &path).await?;
                if !device.has(Capability::ServerRead) {
                    return Err(devices::capability_denied());
                }
                let port = self.extensions.providers.as_ref().ok_or_else(|| {
                    HostError::service(
                        ErrorCode::NotFound,
                        "Creating providers needs a newer Aiden Agent on your computer.",
                        404,
                    )
                })?;
                let key = management_key(request)?;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                // No Bot starts from this path, and provider creation never leaves the foreground.
                let admission = self.deps.devices.acquire(&device.id, true)?;
                // TS `admitDevice(device.id)`: the service re-checks the device before and after
                // each await, so a revocation that lands mid-creation stops it.
                let devices = Arc::clone(&self.deps.devices);
                let device_id = device.id.clone();
                let admitted = move || devices.acquire(&device_id, false).is_ok();
                let created = port.create(&device.id, &key, &body, &admitted).await?;
                drop(admission);
                self.json(request, 201, &created)
            }
            RouteLabel::MemorySettings if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                self.authenticate(request, ctx, &[Capability::WorkspaceRead], &path).await?;
                let port = self.extensions.memory_settings.as_ref().ok_or_else(endpoint_unavailable)?;
                let value = port.get().await?;
                self.json(request, 200, &value)
            }
            RouteLabel::MemorySettings if request.method == "PATCH" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                self.authenticate(request, ctx, &[Capability::WorkspaceManage], &path).await?;
                let port = self.extensions.memory_settings.as_ref().ok_or_else(endpoint_unavailable)?;
                let revision = required_header(request, "if-match")?;
                let value = port.update(&revision, &body).await?;
                self.json(request, 200, &value)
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
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let chat = chats.get(&first_param)?;
                self.json(request, 200, &chat)
            }
            RouteLabel::Chat if request.method == "PATCH" => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let revision = required_header(request, "if-match")?;
                let chats = self.chats()?;
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
                let renamed = chats.rename(&first_param, &revision, &body)?;
                self.json(request, 200, &renamed)
            }
            RouteLabel::Chat if request.method == "DELETE" => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let revision = required_header(request, "if-match")?;
                let chats = self.chats()?;
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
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
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
                let moved = chats.move_chat(&device.id, &first_param, &revision, &key, &body).await?;
                self.json(request, 200, &moved)
            }
            RouteLabel::ChatRead => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, 1_024).await?;
                let through = parse_mark_read(&body)?;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                chats.mark_read(&first_param, through.as_deref())?;
                Ok(http::empty_reply(204))
            }
            RouteLabel::ChatAttachment if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                // Revision 50: a raw picture body needs `attachments:raw` once the device is known.
                let (body, raw) = read_attachment_upload_body(request).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                if raw && !device.has(Capability::AttachmentsRaw) {
                    return Err(crate::devices::capability_denied());
                }
                let chats = self.chats()?;
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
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
                let _turn = begin_chat_mutation(chats, &device, &chat_id, "chat").await?;
                chats.remove_attachment(&device.id, &chat_id, &attachment_id)?;
                Ok(http::empty_reply(204))
            }
            RouteLabel::ChatAttachment if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                let chat_id = found.param("chatId").unwrap_or_default();
                let attachment_id = found.param("attachmentId").unwrap_or_default();
                require_chat_access(chats, &device, chat_id, ChatAccess::Read, "chat").await?;
                let content = chats.attachment_content(chat_id, attachment_id)?;
                Ok(attachment_reply(&content, header_value(request, "if-none-match")))
            }
            RouteLabel::ChatBrowserRecording if request.method == "GET" => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.deps.chats.as_ref().filter(|chats| chats.supports_browser_recordings());
                let chats = chats.ok_or_else(endpoint_unavailable)?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let recording_id = found.param("recordingId").unwrap_or_default();
                let (mime_type, bytes) = chats.browser_recording(&first_param, recording_id).await?;
                Ok(attachment_reply(&chats::AttachmentContent { bytes, mime_type, sha256: None }, None))
            }
            RouteLabel::ChatVisualDocument if request.method == "GET" => {
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.deps.chats.as_ref().filter(|chats| chats.supports_visual_viewer());
                let chats = chats.ok_or_else(endpoint_unavailable)?;
                let appearance = crate::workspace_artifacts::parse_visual_viewer_query(&query)
                    .map_err(|message| HostError::service(ErrorCode::InvalidRequest, message, 400))?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let visual_id = found.param("visualId").unwrap_or_default();
                let document = chats.visual_document(&first_param, visual_id, appearance).await?;
                http::write_visual_document(&negotiation(request), &document)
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
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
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
                let _turn = begin_chat_mutation(chats, &device, &chat_id, "stream").await?;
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
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
                let accepted = chats.start_turn(&device.id, &first_param, &key, &body).await?;
                self.json(request, 202, &accepted)
            }
            RouteLabel::Stream => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let (streams, chats) = self.streams()?;
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &device, &chat_id, ChatAccess::Read, "stream").await?;
                let status = streams.status(&device.id, &first_param)?;
                self.json(request, 200, &status.to_value())
            }
            RouteLabel::StreamEvents => {
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let (streams, chats) = self.streams()?;
                let chat_id = streams.stream_chat_id(&device.id, &first_param)?;
                require_chat_access(chats, &device, &chat_id, ChatAccess::Read, "stream").await?;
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
                require_chat_access(chats, &device, &chat_id, ChatAccess::Read, "stream").await?;
                // Revision 39/61/69: the cards a device asked for, never a wider allow.
                let projection = stream_approval_projection(&device);
                let pending = streams.pending_approval_with(&device.id, &first_param, projection)?;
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
                let _turn = begin_chat_mutation(chats, &device, &chat_id, "stream").await?;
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
                require_chat_access(chats, &device, &chat_id, ChatAccess::Read, "stream").await?;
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
                let _turn = match streams.question_chat_id(&device.id, &prompt_id) {
                    Ok(chat_id) => Some(begin_chat_mutation(chats, &device, &chat_id, "question").await?),
                    Err(_) => None,
                };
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
                let approval_id = first_param.clone();
                // A durable Bot's tool approval: the same route, answered on the Bot's approval
                // bridge, by a device that may use Bots.
                if let Some(sessions) =
                    self.extensions.bots.sessions.as_ref().filter(|sessions| sessions.owns_approval(&approval_id))
                {
                    if !device.has(Capability::BotRead) || !device.has(Capability::BotWrite) {
                        return Err(devices::capability_denied());
                    }
                    let allowed = self.holds_bot_allowed(&device);
                    if scope == Some(ApprovalScope::Always) && !allowed {
                        return Err(invalid("This Bot approval cannot be remembered by this device."));
                    }
                    let decision = match decision {
                        ApprovalDecision::Allow => "allow",
                        ApprovalDecision::Deny => "deny",
                    };
                    let scope = scope.map(|scope| match scope {
                        ApprovalScope::Once => "once",
                        ApprovalScope::Chat => "chat",
                        ApprovalScope::Always => "always",
                    });
                    let answer =
                        sessions.respond_approval(&device.id, &approval_id, decision, &key, scope, allowed).await?;
                    return self.json(request, 200, &answer);
                }
                let (streams, chats) = self.streams()?;
                // TS runs chat access and the required-capability check inside the idempotent
                // action, so a retried key replays its recorded answer even after the approval
                // was resolved and removed. Run the checks only while the approval is live; once
                // it is gone, `respond_approval` replays this key's outcome or answers
                // `approval_expired` itself.
                let mut _turn = None;
                if let Ok(chat_id) = streams.approval_chat_id(&device.id, &approval_id) {
                    _turn = Some(begin_chat_mutation(chats, &device, &chat_id, "approval").await?);
                    if decision == ApprovalDecision::Allow
                        && let Ok(Some(required)) = streams.approval_required_capability(&device.id, &approval_id)
                        && !device.has(required)
                    {
                        return Err(devices::capability_denied());
                    }
                }
                let answer = streams
                    .respond_approval_with(
                        &device.id,
                        &approval_id,
                        decision,
                        &key,
                        scope,
                        stream_approval_projection(&device),
                    )
                    .await?;
                self.json(request, 200, &answer)
            }
            RouteLabel::ChatNewWorktree => {
                require_no_query(&query)?;
                ctx.route = label;
                let body = read_json_body(request, 32_768).await?;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let chats = self
                    .deps
                    .chats
                    .as_ref()
                    .filter(|chats| chats.supports_new_worktrees())
                    .ok_or_else(endpoint_unavailable)?;
                if !device.has(Capability::GitWrite) || !device.has(Capability::ChatNewWorktree) {
                    return Err(devices::capability_denied());
                }
                let revision = required_header(request, "if-match")?;
                let key = management_key(request)?;
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
                let moved = chats.move_to_new_worktree(&device.id, &first_param, &revision, &key, &body).await?;
                self.json(request, 200, &moved)
            }
            RouteLabel::ChatBackgroundJobs => {
                require_no_query(&query)?;
                ctx.route = label;
                let stop = request.method == "POST";
                if stop {
                    require_empty_object(&read_json_body(request, 64).await?)?;
                }
                let device = self
                    .authenticate(
                        request,
                        ctx,
                        &[if stop { Capability::ChatWrite } else { Capability::ChatRead }],
                        &path,
                    )
                    .await?;
                let port = self.extensions.background_jobs.as_ref().ok_or_else(endpoint_unavailable)?;
                if !device.has(Capability::ChatJobs) {
                    return Err(devices::capability_denied());
                }
                let chats = self.chats()?;
                let access = if stop { ChatAccess::Write } else { ChatAccess::Read };
                require_chat_access(chats, &device, &first_param, access, "chat").await?;
                let value = if stop {
                    let job_id = found.param("jobId").unwrap_or_default();
                    if !(job_id.len() == 12
                        && job_id.starts_with("job_")
                        && job_id[4..].bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
                    {
                        return Err(HostError::service(ErrorCode::NotFound, "This job is no longer available.", 404));
                    }
                    port.stop(&first_param, job_id).await?
                } else {
                    port.list(&first_param)?
                };
                self.json(request, 200, &value)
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
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
                let forked = chats.fork(&device.id, &first_param, &revision, &key, &body).await?;
                self.json(request, 201, &forked)
            }
            RouteLabel::ChatForkSummary if request.method == "POST" => {
                require_no_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatWrite], &path).await?;
                let action = found.params.get(1).map(|(_, value)| value.as_str()).unwrap_or_default();
                let chats = self
                    .deps
                    .chats
                    .as_ref()
                    .filter(|chats| chats.supports_fork_summaries() && matches!(action, "retry" | "skip" | "cancel"))
                    .ok_or_else(endpoint_unavailable)?;
                let _turn = begin_chat_mutation(chats, &device, &first_param, "chat").await?;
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
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let catalog =
                    chats.chat_skill_catalog(&device.id, &first_param, device.has(Capability::AppControlsRead)).await?;
                self.json(request, 200, &catalog)
            }
            RouteLabel::ChatContext if request.method == "GET" => {
                let selection = chat_context_query(&query)?;
                ctx.route = label;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self
                    .deps
                    .chats
                    .as_ref()
                    .filter(|chats| chats.supports_context_pressure())
                    .ok_or_else(endpoint_unavailable)?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let pressure = chats
                    .context_pressure(
                        &first_param,
                        selection.as_ref().map(|(provider, model)| (provider.as_str(), model.as_str())),
                    )
                    .await?;
                self.json(request, 200, &pressure)
            }
            RouteLabel::ChatMessages => {
                ctx.route = label;
                let (before, limit) = chat_messages_query(&query)?;
                let device = self.authenticate(request, ctx, &[Capability::ChatRead], &path).await?;
                let chats = self.chats()?;
                require_chat_access(chats, &device, &first_param, ChatAccess::Read, "chat").await?;
                let window = chats.messages_window(&first_param, before.as_deref(), limit)?;
                self.json(request, 200, &window)
            }
            // NOTE R-remote/F5: `/server/keep-awake` (revision 71), `not_found` unless the host's
            // schedules support keep-awake.
            RouteLabel::KeepAwake => {
                require_no_query(&query)?;
                ctx.route = label;
                let write = request.method == "PATCH";
                let body = if write { Some(read_json_body(request, 256).await?) } else { None };
                let capability = if write { Capability::ScheduleWrite } else { Capability::ScheduleRead };
                self.authenticate(request, ctx, &[capability], &path).await?;
                let schedules = self
                    .extensions
                    .schedules
                    .as_ref()
                    .filter(|schedules| schedules.supports_keep_awake())
                    .ok_or_else(endpoint_unavailable)?;
                match body {
                    None => {
                        let status = schedules.keep_awake().await?;
                        self.json(request, 200, &status)
                    }
                    Some(body) => {
                        let revision = required_header(request, "if-match")?;
                        let status = schedules.update_keep_awake(&revision, &body).await?;
                        self.json(request, 200, &status)
                    }
                }
            }
            _ => {
                ctx.route = label;
                // Declared but not served by this host.
                if found.spec.authenticated {
                    self.authenticate(request, ctx, &[], &path).await?;
                }
                Err(endpoint_unavailable())
            }
        }
    }

    /// The Read Aloud routes (`/read-aloud`, `/chats/:id/read-aloud*`).
    async fn read_aloud_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        route: crate::read_aloud::ReadAloudRoute<'_>,
        path: &str,
        query: &str,
    ) -> HostResult<Reply> {
        use crate::read_aloud::{ReadAloudRoute, RouterReadAloudAuthority};
        require_no_query(query)?;
        ctx.route = RouteLabel::ReadAloud;
        let method = request.method.as_str();
        let cap = if method == "GET" { Capability::ChatRead } else { Capability::ChatWrite };
        let device = self.authenticate(request, ctx, &[cap], path).await?;
        let Some(service) = self.extensions.read_aloud.clone() else {
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Read Aloud needs a newer Aiden Agent on your computer.",
                404,
            ));
        };
        let Some(chats) = self.deps.chats.clone() else {
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Read Aloud needs a newer Aiden Agent on your computer.",
                404,
            ));
        };
        let chat_id = match route {
            ReadAloudRoute::GlobalStatus => {
                let status = service.status(None).await?;
                return self.json(request, 200, &status);
            }
            ReadAloudRoute::Chat { chat_id }
            | ReadAloudRoute::Stop { chat_id }
            | ReadAloudRoute::Audio { chat_id, .. } => chat_id,
        };
        let access = if method == "GET" { ChatAccess::Read } else { ChatAccess::Write };
        require_chat_access(&chats, &device, chat_id, access, "chat").await?;
        let chats_for_auth = Arc::clone(&chats);
        let device_for_auth = device.clone();
        let chat_id_owned = chat_id.to_owned();
        let authority: Arc<dyn aiden_tts::remote_tts::RemoteTtsAuthority> = Arc::new(RouterReadAloudAuthority {
            device_id: device.id.clone(),
            chat_id: chat_id_owned.clone(),
            devices: Arc::clone(&self.deps.devices),
            authorize_fn: Arc::new(move || {
                // The playback authority asks synchronously; a Bot policy that cannot answer at
                // once denies.
                require_chat_access(&chats_for_auth, &device_for_auth, &chat_id_owned, ChatAccess::Write, "chat")
                    .now_or_never()
                    .unwrap_or_else(|| Err(unavailable_resource("chat")))
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            }),
        });
        match (method, route) {
            ("GET", ReadAloudRoute::Audio { job_id, segment, offset, .. }) => {
                let chunk = service.read(authority, job_id.to_owned(), segment, offset).await?;
                self.json(request, 200, &chunk)
            }
            ("GET", ReadAloudRoute::Chat { .. }) => {
                let status = service.status(Some(authority)).await?;
                self.json(request, 200, &status)
            }
            ("POST", ReadAloudRoute::Chat { .. }) => {
                let body = read_json_body(request, 4_096).await?;
                let job = service.start(authority, body).await?;
                self.json(request, 200, &job)
            }
            ("POST", ReadAloudRoute::Stop { .. }) => {
                let body = read_json_body(request, 4_096).await?;
                let result = service.stop(authority, body)?;
                self.json(request, 200, &result)
            }
            _ => Err(HostError::service(
                ErrorCode::NotFound,
                "Read Aloud is set up in Aiden Agent on your computer.",
                404,
            )),
        }
    }

    /// The Live voice routes (`/live*`): a paired phone's call to this computer's Live.
    async fn live_voice_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        route: crate::live_voice::LiveVoiceRoute<'_>,
        path: &str,
        query: &str,
    ) -> HostResult<Reply> {
        use crate::live_voice::{LiveVoiceRoute, LiveVoiceUpload, host_error};
        require_no_query(query)?;
        ctx.route = RouteLabel::LiveVoice;
        let Some(service) = self.extensions.live_voice.clone() else {
            // An unwired host has no Live routes at all, whatever the device holds.
            self.authenticate(request, ctx, &[Capability::ServerRead], path).await?;
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Live voice is unavailable on this Aiden installation.",
                404,
            ));
        };
        let device = self.authenticate(request, ctx, &[Capability::LiveVoice], path).await?;
        if device.is_desktop() {
            return Err(HostError::service(
                ErrorCode::CapabilityDenied,
                "Live voice calls are made from a paired phone.",
                403,
            ));
        }
        let authority: Arc<dyn aiden_live::remote_live_voice::AidenRemoteLiveVoiceAuthority> =
            Arc::new(crate::live_voice::DeviceAuthority {
                devices: Arc::clone(&self.deps.devices),
                device_id: device.id.clone(),
            });
        let method = request.method.clone();
        match (method.as_str(), route) {
            ("GET", LiveVoiceRoute::Status) => {
                self.json(request, 200, &crate::live_voice::status_json(&service.status().await))
            }
            ("POST", LiveVoiceRoute::Sessions) => {
                let body = read_json_body(request, 256).await?;
                let started = service.start(authority, &body).await.map_err(host_error)?;
                self.json(request, 201, &started.to_value())
            }
            ("DELETE", LiveVoiceRoute::Session { id, part: None }) => {
                service.stop(&authority, id).map_err(host_error)?;
                Ok(http::empty_reply(204))
            }
            ("GET", LiveVoiceRoute::Session { id, part: Some("events") }) => crate::live_voice::open_live_voice_sse(
                &service,
                authority,
                id,
                self.deps.sse,
                self.deps.shutdown.child_token(),
            ),
            ("POST", LiveVoiceRoute::Session { id, part: Some(part @ ("audio" | "frames")) }) => {
                let upload = if part == "audio" { LiveVoiceUpload::Audio } else { LiveVoiceUpload::Frame };
                upload.require_type(header_value(request, "content-type"))?;
                let body = request.body.read(upload.limit()).await.map_err(|error| upload.body_error(error))?;
                match upload {
                    LiveVoiceUpload::Audio => service.send_audio(&authority, id, &body),
                    LiveVoiceUpload::Frame => service.send_frame(&authority, id, &body),
                }
                .map_err(host_error)?;
                Ok(http::empty_reply(204))
            }
            _ => Err(endpoint_unavailable()),
        }
    }

    /// The simulator-sharing routes (`/simulators*` and `/simulators/hub/*`).
    #[allow(clippy::too_many_lines)]
    async fn simulators_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        path: &str,
        query: &str,
    ) -> HostResult<Reply> {
        ctx.route =
            if path.starts_with("/simulators/hub/") { RouteLabel::SimulatorHub } else { RouteLabel::Simulators };
        let method = request.method.clone();
        let device = self
            .authenticate(request, ctx, &[Capability::SimulatorsControl, Capability::SimulatorsMobile], path)
            .await?;
        let not_exist = || HostError::service(ErrorCode::NotFound, "This Aiden Remote endpoint does not exist.", 404);
        let Some(relay) = self.extensions.simulators.as_ref() else {
            return Err(HostError::service(
                ErrorCode::NotFound,
                "Simulators are unavailable on this Aiden installation.",
                404,
            ));
        };
        let mobile = !device.is_desktop();
        let relay_client_id = device.id.clone();
        let audience = if mobile {
            crate::simulators::AidenRemoteSimulatorAudience::Mobile
        } else {
            crate::simulators::AidenRemoteSimulatorAudience::Desktop
        };
        let route_error = |error: crate::simulators::SimulatorRouteError| -> HostError {
            let code = match error.status {
                400 => ErrorCode::InvalidRequest,
                403 => ErrorCode::CapabilityDenied,
                404 => ErrorCode::NotFound,
                429 => ErrorCode::HandleCapacity,
                502 => ErrorCode::InternalError,
                _ => ErrorCode::InternalError,
            };
            HostError::service(code, error.message, error.status)
        };

        let method_refused =
            || HostError::service(ErrorCode::InvalidRequest, "This method is not allowed on this route.", 405);
        let hub_silent = || HostError::service(ErrorCode::InternalError, "The simulator hub did not respond.", 502);
        // The device service is synchronous, and a desktop job (an install, a boot) can hold it for
        // minutes: waiting for it must not stop the server's other requests.
        let relay = Arc::clone(relay);
        let (known, sharing) = {
            let relay = Arc::clone(&relay);
            blocking(move || (relay.listed_device_ids(mobile), relay.sharing(mobile))).await?
        };
        if !sharing {
            self.simulator_relays.close_for_audience(audience);
        }

        // `/simulators/hub/*`: pipe the validated hub reply (including streams) or relay an upgrade.
        if path.starts_with("/simulators/hub/") {
            if !sharing {
                return Err(HostError::service(ErrorCode::NotFound, "Simulator sharing is off on this Mac.", 404));
            }
            let hub_path = path.strip_prefix("/simulators/hub").unwrap_or_default();
            if hub_path == "/vendor/serve-emu/api/stream-mode" || hub_path == "/vendor/serve-emu/api/stream-settings" {
                return Err(not_exist());
            }
            let params = url_search_params(query);
            let is_upgrade =
                request.headers.get("upgrade").is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
                    && request
                        .headers
                        .get("connection")
                        .is_some_and(|value| value.to_ascii_lowercase().contains("upgrade"));
            if is_upgrade {
                if method != "GET" {
                    return Err(method_refused());
                }
                let decision = aiden_devices::device_hub_proxy::decide_device_hub_route("GET", hub_path, &params, true);
                let upstream_path = match decision {
                    aiden_devices::device_hub_proxy::DeviceHubRoute::Allowed {
                        upstream_path,
                        mutable,
                        device_ids,
                        ..
                    } => {
                        if mobile && hub_path != "/vendor/serve-sim/helper/ws" {
                            return Err(HostError::service(
                                ErrorCode::CapabilityDenied,
                                crate::simulators::MOBILE_SIMULATOR_REFUSAL,
                                403,
                            ));
                        }
                        let _ = mutable;
                        for id in &device_ids {
                            if !known.contains(id) {
                                return Err(HostError::service(
                                    ErrorCode::NotFound,
                                    "That simulator is no longer available.",
                                    404,
                                ));
                            }
                        }
                        upstream_path
                    }
                    aiden_devices::device_hub_proxy::DeviceHubRoute::Denied { status, .. } => {
                        return if status == 405 { Err(method_refused()) } else { Err(not_exist()) };
                    }
                };
                let origin_relay = Arc::clone(&relay);
                let Some(hub_origin) = blocking(move || origin_relay.hub_origin(mobile)).await? else {
                    return Err(HostError::service(
                        ErrorCode::NotFound,
                        "The simulator hub is not running on this Mac.",
                        404,
                    ));
                };
                let header = |name: &str| request.headers.get(name).map(str::to_string);
                let (Some(key), Some(version)) = (header("sec-websocket-key"), header("sec-websocket-version")) else {
                    return Err(invalid("The simulator request is invalid."));
                };
                let handshake =
                    crate::simulators::HubHandshake { key, version, protocol: header("sec-websocket-protocol") };
                let permit = self.open_simulator_relay(&relay_client_id, audience, &relay).map_err(route_error)?;
                let (headers, plan) =
                    crate::simulators::open_hub_upgrade(&hub_origin, &upstream_path, &handshake, mobile, permit)
                        .await
                        .map_err(|_| hub_silent())?;
                return Ok(Reply { status: 101, headers, body: ReplyBody::SimulatorUpgrade(plan) });
            }
            let decision = aiden_devices::device_hub_proxy::decide_device_hub_route(&method, hub_path, &params, false);
            let allowed = match decision {
                aiden_devices::device_hub_proxy::DeviceHubRoute::Allowed {
                    upstream_path, mutable, device_ids, ..
                } => {
                    if mobile
                        && (mutable
                            || !(hub_path.starts_with("/vendor/serve-sim/helper/")
                                && matches!(
                                    hub_path.rsplit('/').next().unwrap_or_default(),
                                    "stream.mjpeg" | "config" | "health"
                                )
                                && hub_path.rsplit('/').nth(1).is_some_and(|s| {
                                    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                                })))
                    {
                        return Err(HostError::service(
                            ErrorCode::CapabilityDenied,
                            crate::simulators::MOBILE_SIMULATOR_REFUSAL,
                            403,
                        ));
                    }
                    for id in &device_ids {
                        if !known.contains(id) {
                            return Err(HostError::service(
                                ErrorCode::NotFound,
                                "That simulator is no longer available.",
                                404,
                            ));
                        }
                    }
                    (upstream_path, mutable)
                }
                aiden_devices::device_hub_proxy::DeviceHubRoute::Denied { status, .. } => {
                    return if status == 405 { Err(method_refused()) } else { Err(not_exist()) };
                }
            };
            let (upstream_path, mutable) = allowed;
            if !matches!(method.as_str(), "GET" | "HEAD" | "POST") {
                return Err(method_refused());
            }
            let body: Option<Vec<u8>> = if method != "POST" {
                None
            } else {
                if hub_path == "/vendor/serve-emu/api/screenshot" {
                    None
                } else if hub_path == "/vendor/serve-emu/api/fold" {
                    let parsed = read_json_body(request, 1_024).await?;
                    let posture = parsed.get("posture").and_then(Value::as_str);
                    if !matches!(posture, Some("closed" | "opened")) {
                        return Err(invalid("The simulator request is invalid."));
                    }
                    Some(serde_json::to_vec(&serde_json::json!({ "posture": posture })).unwrap_or_default())
                } else {
                    let parsed = read_json_body(request, 1_024).await?;
                    let udid = parsed.get("udid").and_then(Value::as_str);
                    if !udid.is_some_and(|v| DEVICE_ID_PATTERN.is_match(v)) {
                        return Err(invalid("The screenshot request is invalid."));
                    }
                    if !known.contains(udid.unwrap_or_default()) {
                        return Err(HostError::service(
                            ErrorCode::NotFound,
                            "That simulator is no longer available.",
                            404,
                        ));
                    }
                    Some(serde_json::to_vec(&serde_json::json!({ "udid": udid })).unwrap_or_default())
                }
            };
            let _ = mutable;
            let origin_relay = Arc::clone(&relay);
            let Some(hub_origin) = blocking(move || origin_relay.hub_origin(mobile)).await? else {
                return Err(HostError::service(
                    ErrorCode::NotFound,
                    "The simulator hub is not running on this Mac.",
                    404,
                ));
            };
            let permit = self.open_simulator_relay(&relay_client_id, audience, &relay).map_err(route_error)?;
            let reply =
                crate::simulators::relay_hub_streamed(&method, &hub_origin, &upstream_path, body.as_deref(), permit)
                    .await
                    .map_err(|_| hub_silent())?;
            return Ok(reply);
        }

        let chat_id = if method == "GET" && path == "/simulators" {
            if query.is_empty() {
                None
            } else if let Some(rest) = query.strip_prefix("chatId=")
                && is_safe_id(rest)
                && !rest.contains('&')
            {
                Some(rest.to_string())
            } else {
                return Err(invalid("The simulator list query is invalid."));
            }
        } else {
            None
        };
        if chat_id.is_none() && !query.is_empty() {
            return Err(invalid("This endpoint does not accept query parameters."));
        }
        if let Some(chat_id) = &chat_id {
            if !device.has(Capability::ChatRead) {
                return Err(devices::capability_denied());
            }
            let chats = self
                .deps
                .chats
                .as_ref()
                .ok_or_else(|| HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404))?;
            require_chat_access(chats, &device, chat_id, ChatAccess::Read, "chat").await?;
        }
        if method == "GET" && path == "/simulators" {
            let (listing, versions) =
                blocking(move || (relay.list(mobile, chat_id.as_deref()), relay.tool_versions())).await?;
            let listing = listing.map_err(route_error)?;
            let value = if listing.sharing {
                let mut value =
                    serde_json::to_value(&listing).map_err(|_| HostError::msg("simulator listing failed"))?;
                // Phones show the helper versions in the viewer's options.
                if let (true, Some((hub, agent)), Some(fields)) = (mobile, versions, value.as_object_mut()) {
                    fields.insert("toolVersions".to_owned(), serde_json::json!({ "hub": hub, "agent": agent }));
                }
                value
            } else {
                serde_json::json!({ "sharing": false, "status": listing.status, "devices": [] })
            };
            let value =
                aiden_json::parse(&value.to_string()).map_err(|_| HostError::msg("simulator listing failed"))?;
            return self.json(request, 200, &value);
        }
        if chat_id.is_some() {
            return Err(invalid("This endpoint does not accept query parameters."));
        }
        if method != "POST" {
            return Err(not_exist());
        }
        if mobile && (path == "/simulators/settings" || path == "/simulators/action") {
            return Err(HostError::service(
                ErrorCode::CapabilityDenied,
                crate::simulators::MOBILE_SIMULATOR_REFUSAL,
                403,
            ));
        }
        let body = read_json_body(request, 4_096).await?;
        if !sharing {
            return Err(HostError::service(ErrorCode::NotFound, "Simulator sharing is off on this Mac.", 404));
        }
        let require_device = || -> HostResult<String> {
            let record = body.as_object().ok_or_else(|| invalid("The simulator request is invalid."))?;
            if record.len() != 1 {
                return Err(invalid("The simulator request is invalid."));
            }
            let device_id = record.get("deviceId").and_then(Value::as_str);
            if !device_id.is_some_and(|id| DEVICE_ID_PATTERN.is_match(id)) {
                return Err(invalid("The simulator request is invalid."));
            }
            let device_id = device_id.unwrap_or_default().to_string();
            if !known.contains(&device_id) {
                return Err(HostError::service(ErrorCode::NotFound, "That simulator is no longer available.", 404));
            }
            Ok(device_id)
        };
        let to_wire = |settings: DeviceSettings| -> HostResult<Value> {
            let text = serde_json::to_string(&settings).map_err(|_| HostError::msg("simulator settings failed"))?;
            aiden_json::parse(&text).map_err(|_| HostError::msg("simulator settings failed"))
        };
        match path {
            "/simulators/open" => {
                let device_id = require_device()?;
                let opened = blocking(move || relay.open_hub(mobile, &device_id)).await?.map_err(route_error)?;
                let text = serde_json::to_string(&serde_json::json!({ "device": opened }))
                    .map_err(|_| HostError::msg("simulator open failed"))?;
                let value = aiden_json::parse(&text).map_err(|_| HostError::msg("simulator open failed"))?;
                self.json(request, 200, &value)
            }
            "/simulators/shutdown" => {
                let device_id = require_device()?;
                blocking(move || relay.shutdown_hub(mobile, &device_id)).await?.map_err(route_error)?;
                let value = aiden_json::json!({ "ok": true });
                self.json(request, 200, &value)
            }
            "/simulators/settings" => {
                let device_id = require_device()?;
                let settings = blocking(move || relay.settings_of(&device_id)).await?.map_err(route_error)?;
                self.json(request, 200, &to_wire(settings)?)
            }
            "/simulators/action" => {
                let serde_body: serde_json::Value = serde_json::from_str(&aiden_json::to_string(&body))
                    .map_err(|_| invalid("The simulator action is invalid."))?;
                let mut obj =
                    serde_body.as_object().cloned().ok_or_else(|| invalid("The simulator action is invalid."))?;
                obj.insert("hostId".to_string(), serde_json::Value::String(LOCAL_DEVICE_HOST_ID.to_string()));
                let input = aiden_devices::shared::parse_device_action_input(&serde_json::Value::Object(obj))
                    .ok_or_else(|| invalid("The simulator action is invalid."))?;
                if !known.contains(&input.device_id) {
                    return Err(HostError::service(ErrorCode::NotFound, "That simulator is no longer available.", 404));
                }
                let settings = blocking(move || relay.action_of(mobile, input)).await?.map_err(route_error)?;
                self.json(request, 200, &to_wire(settings)?)
            }
            _ => Err(not_exist()),
        }
    }

    /// The scheduled-task routes (`/scheduled-tasks*`).
    async fn scheduled_tasks(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        query: &str,
        path: &str,
        found: &RouteMatch,
    ) -> HostResult<Reply> {
        let template = found.spec.template;
        let method = request.method.clone();
        let port = || self.extensions.schedules.as_ref().ok_or_else(endpoint_unavailable);
        match (method.as_str(), template) {
            ("GET", "/scheduled-tasks") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let device = self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let list = port()?.list_async(&device.id).await?;
                self.json(request, 200, &list)
            }
            ("POST", "/scheduled-tasks") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ScheduleWrite], path).await?;
                let key = management_key(request)?;
                let created = port()?.create(&device.id, &key, &body).await?;
                self.json(request, 201, &created)
            }
            ("GET", "/scheduled-tasks/scripts") => {
                ctx.route = RouteLabel::ScheduledTasks;
                let workspace = scheduled_scripts_query(query)?;
                let device = self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let scripts = port()?.scripts_async(&device.id, workspace.as_deref()).await?;
                self.json(request, 200, &scripts)
            }
            ("GET", "/scheduled-tasks/mcp-servers") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let servers = port()?.mcp_servers_async().await?;
                self.json(request, 200, &servers)
            }
            ("GET", "/scheduled-tasks/notifications") => {
                ctx.route = RouteLabel::ScheduledTasks;
                let since = scheduled_notifications_query(query)?;
                self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let feed = port()?.notifications_async(&since).await?;
                self.json(request, 200, &feed)
            }
            ("GET", "/scheduled-tasks/{taskId}/runs") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let task_id = found.param("taskId").unwrap_or_default();
                let runs = port()?.runs_async(task_id).await?;
                self.json(request, 200, &runs)
            }
            (
                "POST",
                "/scheduled-tasks/{taskId}/pause"
                | "/scheduled-tasks/{taskId}/resume"
                | "/scheduled-tasks/{taskId}/run",
            ) => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let device = self.authenticate(request, ctx, &[Capability::ScheduleWrite], path).await?;
                let task_id = found.param("taskId").unwrap_or_default();
                let action = template.rsplit('/').next().unwrap_or_default();
                let key = management_key(request)?;
                let revision = required_header(request, "if-match")?;
                let outcome = port()?.action(&device.id, task_id, action, &revision, &key, None).await?;
                match outcome {
                    aiden_remote_host::ports::ActionOutcome::Body(value) => self.json(request, 202, &value),
                    aiden_remote_host::ports::ActionOutcome::Empty => Ok(http::empty_reply(204)),
                }
            }
            // NOTE R-remote/F5: the TS revision-71 schedule routes (preview, settings, one task).
            ("POST", "/scheduled-tasks/preview") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let preview = port()?.preview(&body)?;
                self.json(request, 200, &preview)
            }
            ("GET", "/scheduled-tasks/settings") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let settings = port()?.settings().await?;
                self.json(request, 200, &settings)
            }
            ("PATCH", "/scheduled-tasks/settings") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                self.authenticate(request, ctx, &[Capability::ScheduleWrite], path).await?;
                let port = port()?;
                let revision = required_header(request, "if-match")?;
                let settings = port.update_settings(&revision, &body).await?;
                self.json(request, 200, &settings)
            }
            ("GET", "/scheduled-tasks/{taskId}") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let device = self.authenticate(request, ctx, &[Capability::ScheduleRead], path).await?;
                let task_id = found.param("taskId").unwrap_or_default();
                let task = port()?.get(&device.id, task_id).await?;
                self.json(request, 200, &task)
            }
            ("PATCH", "/scheduled-tasks/{taskId}") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                let body = read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?;
                let device = self.authenticate(request, ctx, &[Capability::ScheduleWrite], path).await?;
                let port = port()?;
                let task_id = found.param("taskId").unwrap_or_default();
                let revision = required_header(request, "if-match")?;
                let task = port.update(&device.id, task_id, &revision, &body).await?;
                self.json(request, 200, &task)
            }
            ("DELETE", "/scheduled-tasks/{taskId}") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::ScheduledTasks;
                self.authenticate(request, ctx, &[Capability::ScheduleWrite], path).await?;
                let port = port()?;
                let task_id = found.param("taskId").unwrap_or_default();
                let revision = required_header(request, "if-match")?;
                port.remove(task_id, &revision).await?;
                Ok(http::empty_reply(204))
            }
            _ => {
                ctx.route = RouteLabel::ScheduledTasks;
                self.authenticate(request, ctx, &[], path).await?;
                Err(endpoint_unavailable())
            }
        }
    }

    /// The on-device speech routes (`/speech*`).
    async fn speech(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        query: &str,
        path: &str,
        found: &RouteMatch,
    ) -> HostResult<Reply> {
        let template = found.spec.template;
        let method = request.method.clone();
        let port = || self.extensions.speech.as_ref().ok_or_else(endpoint_unavailable);
        fn wire<T: serde::Serialize>(val: &T) -> HostResult<Value> {
            let text = serde_json::to_string(val).map_err(|e| HostError::msg(e.to_string()))?;
            aiden_json::parse(&text).map_err(|e| HostError::msg(e.to_string()))
        }
        let to_serde = |val: &Value| -> serde_json::Value {
            serde_json::from_str(&aiden_json::to_string(val)).unwrap_or(serde_json::Value::Null)
        };
        match (method.as_str(), template) {
            ("GET", "/speech") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Speech;
                self.authenticate(request, ctx, &[Capability::ServerRead], path).await?;
                let status = port()?.status().await?;
                self.json(request, 200, &wire(&status)?)
            }
            ("PATCH", "/speech") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Speech;
                let body = read_json_body(request, crate::speech::AIDEN_REMOTE_SPEECH_SELECT_MAX_BYTES).await?;
                self.authenticate(request, ctx, &[Capability::ChatWrite], path).await?;
                let status = port()?.select(&to_serde(&body)).await?;
                self.json(request, 200, &wire(&status)?)
            }
            ("POST", "/speech/models/{modelId}/download") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Speech;
                self.authenticate(request, ctx, &[Capability::ChatWrite], path).await?;
                let model_id = found.param("modelId").unwrap_or_default();
                let status = port()?.start_download(model_id).await?;
                self.json(request, 202, &wire(&status)?)
            }
            ("DELETE", "/speech/models/{modelId}/download") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Speech;
                self.authenticate(request, ctx, &[Capability::ChatWrite], path).await?;
                let model_id = found.param("modelId").unwrap_or_default();
                let status = port()?.cancel_download(model_id).await?;
                self.json(request, 200, &wire(&status)?)
            }
            ("DELETE", "/speech/models/{modelId}") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Speech;
                self.authenticate(request, ctx, &[Capability::ChatWrite], path).await?;
                let model_id = found.param("modelId").unwrap_or_default();
                let status = port()?.delete_model(model_id).await?;
                self.json(request, 200, &wire(&status)?)
            }
            ("POST", "/speech/transcriptions") => {
                require_no_query(query)?;
                ctx.route = RouteLabel::Speech;
                // Reject unpaired peers before buffering the larger bounded speech body, then
                // re-authenticate through the mutation fence after parsing so a revocation that
                // races the upload still prevents admission (TS `authenticateCredential` + `authenticate`).
                let credentials = Credentials {
                    protocol_version: header_value(request, "aiden-protocol-version"),
                    authorization: header_value(request, "authorization"),
                };
                devices::authenticate(self.deps.devices.as_ref(), &credentials, &[Capability::ChatWrite]).await?;
                let gzip = crate::speech::speech_request_gzip(header_value(request, "content-encoding"))?;
                let body =
                    read_json_body_encoded(request, crate::speech::AIDEN_REMOTE_MAX_SPEECH_REQUEST_BYTES, gzip).await?;
                self.authenticate(request, ctx, &[Capability::ChatWrite], path).await?;
                let transcript = port()?.transcribe(&to_serde(&body)).await?;
                self.json(request, 200, &wire(&transcript)?)
            }
            _ => {
                ctx.route = RouteLabel::Speech;
                self.authenticate(request, ctx, &[], path).await?;
                Err(endpoint_unavailable())
            }
        }
    }

    /// The `/server` projection for `device`.
    pub fn server_projection(&self, device: &Device) -> Value {
        let capabilities = self.served_capabilities(device, &device.capabilities);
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
            let advertised = self.advertised_capabilities(device);
            body.insert(
                "serverCapabilities",
                Value::Array(advertised.iter().map(|c| Value::from(c.as_str())).collect()),
            );
        }
        body.insert("connectionMode", (self.deps.connection_mode)().into());
        body.insert(
            "features",
            Value::Array(
                server_features(&device.device_type, &self.feature_support()).into_iter().map(Value::from).collect(),
            ),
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
