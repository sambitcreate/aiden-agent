//! Shared peer host types (`renderer/shared/peer-host.ts` and
//! `renderer/shared/peer-project-clone.ts`).

use std::collections::HashSet;

use aiden_json::{Object, Value};
use aiden_remote_host::workspaces::parse_clone_url;
use serde::{Deserialize, Serialize};

use crate::routes::{PeerRouteKind, PeerRouteOrigin};

/// Identifier for this local computer (`LOCAL_HOST_ID`).
pub const LOCAL_HOST_ID: &str = "local";
/// Maximum number of paired peer hosts stored at once (`MAX_PEER_HOSTS`).
pub const MAX_PEER_HOSTS: usize = 32;

/// Feature token advertised by hosts supporting peer project cloning.
pub const PEER_PROJECT_CLONE_FEATURE: &str = "workspace-clone-v1";
pub use aiden_remote_host::peer_project_file_io::{
    PEER_PROJECT_FILE_MAX_BYTES, PEER_PROJECT_FILES_MAX_BYTES, PEER_PROJECT_FILES_MAX_COUNT,
    is_peer_project_environment_file,
};
/// Timeout for a peer project clone (90 s, inside the 2-minute selection window).
pub const PEER_PROJECT_CLONE_TIMEOUT_MS: u64 = 90_000;

/// Resource identity independent of display names and transport addresses (`HostResource`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostResource {
    /// Host identifier (`local` or remote instance id).
    pub host_id: String,
    /// Resource identifier on that host.
    pub resource_id: String,
}

/// Validates a host or resource identifier (`^[A-Za-z0-9._:-]{1,160}$`).
pub fn host_identifier(value: &str) -> Result<String, String> {
    if (1..=160).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        Ok(value.to_owned())
    } else {
        Err("Invalid host resource identifier.".to_owned())
    }
}

/// Canonical JSON key `["<hostId>","<resourceId>"]` (`hostResourceKey`).
pub fn host_resource_key(reference: &HostResource) -> Result<String, String> {
    let host_id = host_identifier(&reference.host_id)?;
    let resource_id = host_identifier(&reference.resource_id)?;
    Ok(aiden_json::to_string(&aiden_json::json!([host_id, resource_id])))
}

/// Mints one idempotency key per user intent (`mintPeerIdempotencyKey`).
pub fn mint_peer_idempotency_key() -> String {
    format!("aiden-{}", uuid::Uuid::new_v4())
}

/// Validates a renderer-minted pairing attempt id (`^[A-Za-z0-9_-]{8,64}$`).
pub fn peer_pairing_attempt_id(value: &str) -> Result<String, String> {
    if (8..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        Ok(value.to_owned())
    } else {
        Err("Invalid pairing attempt.".to_owned())
    }
}

/// Summary connection state exposed on [`PeerHostView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerConnectionState {
    Disabled,
    Disconnected,
    Connecting,
    Connected,
    Unavailable,
}

/// Route summary on [`PeerHostView`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHostRouteView {
    pub id: String,
    pub kind: PeerRouteKind,
    pub origin: PeerRouteOrigin,
    pub active: bool,
}

/// Public paired-host view (`PeerHostView`, never contains credentials or endpoints).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHostView {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub state: PeerConnectionState,
    pub features: Vec<String>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_route_kind: Option<PeerRouteKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routes: Option<Vec<PeerHostRouteView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_suppressed_routes: Option<bool>,
}

/// Why a supervisor stopped retrying (`PeerBlockedReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerBlockedReason {
    Auth,
    IdentityChanged,
    Protocol,
}

/// Main-process per-host supervisor state (`PeerSupervisorState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PeerSupervisorState {
    Disabled,
    Connecting {
        attempt: u32,
    },
    Connected {
        since: i64,
    },
    Backoff {
        attempt: u32,
        #[serde(rename = "retryAt")]
        retry_at: i64,
    },
    Blocked {
        reason: PeerBlockedReason,
    },
}

/// Host feed subscription state (`PeerFeedState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerFeedState {
    Off,
    Unsupported,
    Syncing,
    Live,
}

/// Sanitized transport failure category (`PeerConnectionFailure`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeerConnectionFailure {
    Timeout,
    Dns,
    Refused,
    Network,
    Tls,
    Unreachable,
    InvalidResponse,
}

/// A pause the other computer reports about itself (`PeerHostEventLoopStall`): for `duration_ms` its
/// app answered nobody. The numbers are finite and positive (`parse_event_loop_stall`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHostEventLoopStall {
    pub detected_at: String,
    pub duration_ms: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_average: Option<f64>,
    pub cpu_count: u64,
    /// How far that computer's clock, which `detected_at` is read from, is ahead of this one's.
    /// Negative: it is behind.
    #[serde(default)]
    pub clock_ahead_ms: i64,
}

impl Eq for PeerHostEventLoopStall {}

/// Per-host live status (`PeerHostStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHostStatus {
    pub host_id: String,
    pub generation: u64,
    pub state: PeerSupervisorState,
    pub feed: PeerFeedState,
    pub stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<PeerConnectionFailure>,
    /// The latest pause that computer reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_event_loop_stall: Option<PeerHostEventLoopStall>,
}

/// One run's state in the host feed (`PeerRunState`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRunState {
    pub chat_id: String,
    pub run_id: String,
    pub state: String,
    pub unread: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention_summary: Option<String>,
}

/// Credential-free repository identity (`PeerRepositoryIdentity`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRepositoryIdentity {
    pub canonical_key: String,
    pub relative_path: String,
}

/// Full cached host-feed snapshot (`PeerHostFeedSnapshot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHostFeedSnapshot {
    pub host_id: String,
    pub epoch: Option<String>,
    pub sequence: u64,
    pub stale: bool,
    pub summaries: Vec<Value>,
    pub workspaces: Vec<Value>,
    pub bots: Vec<Value>,
    pub runs: Vec<PeerRunState>,
}

/// Incremental change emitted on `remote:host-feed` (`PeerHostFeedChange`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum PeerHostFeedChange {
    #[serde(rename = "reset")]
    Reset { summaries: Vec<Value>, workspaces: Vec<Value>, bots: Vec<Value>, runs: Vec<PeerRunState> },
    #[serde(rename = "chat.upsert")]
    ChatUpsert { row: Value },
    #[serde(rename = "workspace.upsert")]
    WorkspaceUpsert { row: Value },
    #[serde(rename = "bot.upsert")]
    BotUpsert { row: Value },
    #[serde(rename = "chat.remove")]
    ChatRemove { id: String },
    #[serde(rename = "workspace.remove")]
    WorkspaceRemove { id: String },
    #[serde(rename = "bot.remove")]
    BotRemove { id: String },
    #[serde(rename = "run.state")]
    RunState { run: PeerRunState },
    #[serde(rename = "stale")]
    Stale { stale: bool },
}

/// One host-feed broadcast message (`PeerHostFeedMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHostFeedMessage {
    pub host_id: String,
    pub epoch: Option<String>,
    pub sequence: u64,
    pub change: PeerHostFeedChange,
}

/// Target of a live run stream (`PeerRunTarget`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PeerRunTarget {
    Chat {
        #[serde(rename = "chatId")]
        chat_id: String,
    },
    Run {
        #[serde(rename = "runId")]
        run_id: String,
    },
}

/// Validated run-stream event (`PeerRunEvent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRunEvent {
    pub protocol_version: u32,
    pub stream_id: String,
    pub sequence: u64,
    pub timestamp: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub terminal: bool,
    pub payload: Object,
}

/// State of a live run stream (`PeerRunStreamState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerRunStreamState {
    Streaming,
    Idle,
    Ended,
    Gone,
    Waiting,
}

/// Broadcast on `remote:peer-run-frame` (`PeerRunFrameMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PeerRunFrameMessage {
    Event {
        #[serde(rename = "hostId")]
        host_id: String,
        key: String,
        #[serde(rename = "runId")]
        run_id: String,
        #[serde(rename = "chatId")]
        chat_id: Option<String>,
        event: PeerRunEvent,
    },
    State {
        #[serde(rename = "hostId")]
        host_id: String,
        key: String,
        #[serde(rename = "runId")]
        run_id: Option<String>,
        #[serde(rename = "chatId")]
        chat_id: Option<String>,
        state: PeerRunStreamState,
    },
}

/// Return value when subscribing to a live peer run (`PeerRunSubscription`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerRunSubscription {
    pub subscription_id: String,
    pub key: String,
    pub run_id: Option<String>,
    pub chat_id: Option<String>,
    pub state: PeerRunStreamState,
    pub events: Vec<PeerRunEvent>,
    pub truncated: bool,
}

/// Sanitized error details from a host error envelope (`PeerOperationErrorDetails`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerOperationErrorDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
}

/// Sanitized error returned to renderers from a peer operation (`PeerOperationError`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerOperationError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<PeerOperationErrorDetails>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reconciled: Option<Value>,
}

/// Outcome of a renderer-initiated peer operation (`PeerOperationOutcome`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PeerOperationOutcome {
    Ok { ok: bool, value: Value },
    Err { ok: bool, error: PeerOperationError },
}

impl PeerOperationOutcome {
    /// Constructs a successful outcome.
    pub fn ok(value: Value) -> Self {
        Self::Ok { ok: true, value }
    }

    /// Constructs a failed outcome.
    pub fn err(error: PeerOperationError) -> Self {
        Self::Err { ok: false, error }
    }
}

/// One discovered desktop device (`PeerDiscoveredDevice`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerDiscoveredDevice {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    pub route: PeerRouteKind,
    pub pairing_requests: bool,
    pub paired: bool,
}

/// Tailscale status failure shown in discovery state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerDiscoveryTailscaleWarning {
    pub status: String,
    pub reason: String,
}

/// Discovery scan snapshot (`PeerDiscoveryState`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerDiscoveryState {
    pub scanning: bool,
    pub devices: Vec<PeerDiscoveredDevice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tailscale: Option<PeerDiscoveryTailscaleWarning>,
}

/// Why a pairing attempt ended without a paired host (`PeerPairingFailure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PeerPairingFailure {
    Denied,
    Expired,
    Cancelled,
    RateLimited {
        #[serde(rename = "retryAfterSeconds", skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<u64>,
    },
    Closed,
    Unsupported,
    InvalidCode,
    Failed {
        message: String,
    },
}

/// Result of a pairing attempt (`PeerPairingResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PeerPairingResult {
    Ok { ok: bool, host: PeerHostView },
    Err { ok: bool, outcome: PeerPairingFailure },
}

impl PeerPairingResult {
    /// Successful pairing result.
    pub fn ok(host: PeerHostView) -> Self {
        Self::Ok { ok: true, host }
    }

    /// Failed pairing result.
    pub fn err(outcome: PeerPairingFailure) -> Self {
        Self::Err { ok: false, outcome }
    }
}

/// Progress pushed to the requesting window once both screens show the same match code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerPairingProgress {
    pub attempt_id: String,
    pub match_code: String,
    pub expires_at: String,
}

/// One environment file transferred during a peer project clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerProjectFile {
    pub name: String,
    pub content: String,
}

/// Metadata for one selectable environment file in [`PeerProjectSource`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerProjectFileInfo {
    pub name: String,
    pub bytes: usize,
}

/// Preview of a local project eligible for cloning to a peer computer (`PeerProjectSource`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerProjectSource {
    pub name: String,
    pub url: String,
    pub repository_name: String,
    pub files: Vec<PeerProjectFileInfo>,
}

/// Validated peer project clone request (`PeerProjectCloneRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerProjectCloneRequest {
    pub mode: String,
    pub selection: String,
    pub url: String,
    pub files: Vec<PeerProjectFile>,
}

fn is_selection_token(value: &str) -> bool {
    value.len() == 47
        && value.starts_with("sel_")
        && value[4..].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Validates a peer project clone request (`parsePeerProjectClone`).
pub fn parse_peer_project_clone(value: &Value) -> Result<PeerProjectCloneRequest, String> {
    let Some(row) = value.as_object() else {
        return Err("Invalid project clone request.".to_owned());
    };
    if row.get("mode").and_then(Value::as_str) != Some("clone")
        || row.keys().any(|k| !matches!(k.as_str(), "mode" | "selection" | "url" | "files"))
    {
        return Err("Invalid project clone request.".to_owned());
    }
    let selection = row
        .get("selection")
        .and_then(Value::as_str)
        .filter(|s| is_selection_token(s))
        .ok_or_else(|| "Invalid project clone request.".to_owned())?;
    let raw_files = row
        .get("files")
        .and_then(Value::as_array)
        .filter(|f| f.len() <= PEER_PROJECT_FILES_MAX_COUNT)
        .ok_or_else(|| "Invalid project clone request.".to_owned())?;
    let raw_url = row.get("url").and_then(Value::as_str).unwrap_or_default();
    let url = parse_clone_url(raw_url)
        .ok_or_else(|| "Choose a repository with a credential-free HTTPS or SSH remote.".to_owned())?;

    let mut seen = HashSet::new();
    let mut total_bytes: usize = 0;
    let mut files = Vec::with_capacity(raw_files.len());
    for entry in raw_files {
        let Some(file) = entry.as_object() else {
            return Err("Invalid environment file transfer.".to_owned());
        };
        if file.keys().any(|k| k != "name" && k != "content") {
            return Err("Invalid environment file transfer.".to_owned());
        }
        let Some(name) = file.get("name").and_then(Value::as_str) else {
            return Err("Invalid environment file transfer.".to_owned());
        };
        let Some(content) = file.get("content").and_then(Value::as_str) else {
            return Err("Invalid environment file transfer.".to_owned());
        };
        let lower = name.to_ascii_lowercase();
        if !is_peer_project_environment_file(name) || !seen.insert(lower) || content.contains('\0') {
            return Err("Invalid environment file transfer.".to_owned());
        }
        let size = content.len();
        total_bytes = total_bytes.saturating_add(size);
        if size > PEER_PROJECT_FILE_MAX_BYTES || total_bytes > PEER_PROJECT_FILES_MAX_BYTES {
            return Err("The selected environment files exceed the transfer limit.".to_owned());
        }
        files.push(PeerProjectFile { name: name.to_owned(), content: content.to_owned() });
    }
    Ok(PeerProjectCloneRequest { mode: "clone".to_owned(), selection: selection.to_owned(), url, files })
}
