//! The phone's chat surface (`AidenRemoteChatService` in `main/services/aiden-remote-chats.ts`),
//! v0.1 slice: chat and message projections with their revision, the transcript-free summary
//! pages with signed cursors, the messages window, chat creation, and turn admission.
//!
//! Turns are admitted here and run by a [`TurnRunner`] (the app wires the chat orchestration);
//! their events reach the phone through the stream service.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use aiden_json::{JsString, Object, Value};
use aiden_remote_crypto::RandomSource;
use aiden_remote_host::operations::{ActionError, IdempotencyLedger, LedgerError, LedgerOptions, OperationScope};
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::streams::{StreamOwner, StreamService};
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult, ServiceError};
use aiden_remote_proto::ErrorCode;
use base64::Engine as _;
use hmac::{KeyInit as _, Mac as _};
use sha2::Digest as _;

use crate::http::{is_safe_id, response_too_large};

/// `SUMMARY_CURSOR_TTL_MS`.
pub const SUMMARY_CURSOR_TTL_MS: i64 = 5 * 60_000;
/// `MAX_SUMMARY_SNAPSHOTS`.
pub const MAX_SUMMARY_SNAPSHOTS: usize = 16;
/// `AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_DEFAULT_LIMIT`.
pub const MESSAGES_WINDOW_DEFAULT_LIMIT: u32 = 50;
/// `AIDEN_REMOTE_CHAT_MESSAGES_WINDOW_MAX_LIMIT`.
pub const MESSAGES_WINDOW_MAX_LIMIT: u32 = 200;
const DEFAULT_WORKSPACE_ID: &str = "default";
const MAX_JSON: usize = aiden_remote_proto::MAX_JSON_RESPONSE_BYTES;

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The chat store as this service reads and appends to it.
pub trait ChatBackend: Send + Sync {
    /// Index metadata of every chat (no transcripts).
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>>;
    /// Every chat's index metadata (any surface).
    fn list_all(&self) -> HostResult<Vec<Object>>;
    /// Regular chats, optionally in one workspace.
    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>>;
    /// One chat with its messages.
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>>;
    /// A new empty chat.
    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object>;
    /// Appends a message and records the chat's selection.
    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object>;
}

fn store_error(error: impl std::fmt::Display) -> HostError {
    HostError::msg(error.to_string())
}

impl ChatBackend for aiden_chats::store::ChatStore {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        aiden_chats::store::ChatStore::list_summary_metadata(self).map_err(store_error)
    }

    fn list_all(&self) -> HostResult<Vec<Object>> {
        self.list(None).map_err(store_error)
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        aiden_chats::store::ChatStore::list_regular(self, workspace_id).map_err(store_error)
    }

    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        aiden_chats::store::ChatStore::get(self, chat_id).map_err(store_error)
    }

    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        aiden_chats::store::ChatStore::create(
            self,
            aiden_chats::store::NewChat {
                workspace_id: Some(workspace_id.to_owned()),
                provider_id: provider_id.map(str::to_owned),
                model: model.map(str::to_owned),
                ..Default::default()
            },
        )
        .map_err(store_error)
    }

    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        self.append_message(
            chat_id,
            message,
            aiden_chats::store::AppendMeta {
                provider_id: Some(provider_id.to_owned()),
                model: Some(model.to_owned()),
                auto_title: true,
                reject_feature_owned: true,
                ..Default::default()
            },
        )
        .map_err(store_error)
    }
}

/// A turn ready to run: the stream exists and the user message is saved.
pub struct TurnStart {
    /// The device that started it.
    pub device_id: String,
    /// Chat.
    pub chat_id: String,
    /// Stream.
    pub stream_id: String,
    /// Turn.
    pub turn_id: String,
    /// The user's text.
    pub text: String,
    /// Resolved provider.
    pub provider_id: String,
    /// Resolved model.
    pub model_id: String,
    /// Requested thinking level.
    pub thinking_level: Option<String>,
    /// The stream's owner, through which the run publishes its events.
    pub owner: StreamOwner,
}

/// Why a runner refused a turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnRefusal {
    /// The chat already runs a turn.
    Busy,
    /// Anything else, with a visible message.
    Failed(String),
}

/// Runs, stops and answers generations (the app's chat orchestration).
pub trait TurnRunner: Send + Sync {
    /// Whether `chat_id` has a live turn.
    fn is_busy(&self, chat_id: &str) -> bool;
    /// Starts the turn; resolves once it is admitted.
    fn start(&self, start: TurnStart) -> BoxFut<'_, Result<(), TurnRefusal>>;
    /// Stops the run owned by `owner_document_id`.
    fn cancel(&self, stream_id: &str, owner_document_id: &str) -> bool;
    /// Answers a tool approval inside the run.
    fn approve(
        &self,
        approval_id: &str,
        decision: aiden_remote_proto::dto::ApprovalDecision,
        owner_document_id: &str,
        scope: Option<aiden_remote_proto::dto::ApprovalScope>,
    ) -> bool;
}

/// `AidenRemoteChatClassification`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Classification {
    /// The owning Bot.
    pub bot_id: Option<String>,
}

/// Services this chat surface runs on.
pub struct ChatServiceDeps {
    /// The chat store.
    pub store: Arc<dyn ChatBackend>,
    /// Streams (turns create one each).
    pub streams: StreamService,
    /// The model catalog (`resolve` reads it).
    pub models: Arc<dyn ModelsPort>,
    /// The runner.
    pub turns: Arc<dyn TurnRunner>,
    /// Wall clock (ms).
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Randomness (summary snapshots, cursor key).
    pub random: Arc<dyn RandomSource>,
    /// `randomUUID()` for turn, stream and message ids.
    pub uuid: Arc<dyn Fn() -> String + Send + Sync>,
}

struct Snapshot {
    id: String,
    expires_at: i64,
    summaries: Vec<Value>,
    pages: Vec<(String, Page)>,
}

#[derive(Clone)]
struct Page {
    summaries: Vec<Value>,
    next_offset: Option<usize>,
}

/// `AidenRemoteChatService`.
pub struct ChatService {
    deps: ChatServiceDeps,
    cursor_secret: Vec<u8>,
    snapshots: Mutex<VecDeque<Snapshot>>,
    idempotency: IdempotencyLedger,
    /// Chats whose turn admission is between the busy check and the runner's start. TS reserves
    /// the chat with `beginSurfaceGeneration` before the user message is appended; this set is
    /// that reservation, so two concurrent turns cannot both save a message.
    claims: Arc<Mutex<HashSet<String>>>,
}

/// Releases a chat's turn-admission claim when admission ends, however it ends.
struct TurnClaim {
    claims: Arc<Mutex<HashSet<String>>>,
    chat_id: String,
}

impl TurnClaim {
    fn try_new(claims: &Arc<Mutex<HashSet<String>>>, chat_id: &str) -> Option<Self> {
        let inserted = claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(chat_id.to_owned());
        inserted.then(|| Self { claims: Arc::clone(claims), chat_id: chat_id.to_owned() })
    }
}

impl Drop for TurnClaim {
    fn drop(&mut self) {
        self.claims.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&self.chat_id);
    }
}

fn not_found_chat() -> HostError {
    HostError::service(ErrorCode::NotFound, "This Aiden chat no longer exists.", 404)
}

fn safe_id(value: &str, label: &str) -> HostResult<String> {
    if is_safe_id(value) {
        Ok(value.to_owned())
    } else {
        Err(HostError::service(ErrorCode::InvalidRequest, format!("The {label} identifier is invalid."), 400))
    }
}

fn cursor_invalid() -> HostError {
    HostError::service(ErrorCode::InvalidRequest, "The chat summary cursor is invalid.", 400)
}

fn cursor_expired() -> HostError {
    HostError::service(ErrorCode::InvalidRequest, "The chat summary cursor is invalid or expired.", 400)
}

fn ledger_error(error: LedgerError) -> HostError {
    match error {
        LedgerError::Action(error) => error,
        LedgerError::Contract(code) | LedgerError::Replayed(code) => ServiceError::new(
            code.error_code(),
            "This chat request cannot be safely repeated.",
            if code == aiden_remote_host::operations::ContractCode::IdempotencyCapacity { 429 } else { 409 },
        )
        .into(),
    }
}

impl ChatService {
    /// A service over `deps`. The summary cursor key is random per process, as in TS.
    pub fn new(deps: ChatServiceDeps) -> HostResult<Self> {
        let cursor_secret = deps.random.bytes(32).map_err(|_| HostError::msg("Aiden could not read randomness."))?;
        let now = Arc::clone(&deps.now);
        let uuid = Arc::clone(&deps.uuid);
        let idempotency =
            IdempotencyLedger::new(None, LedgerOptions::new(now, Arc::new(move || format!("op_chat_{}", uuid()))))
                .map_err(|_| HostError::msg("Aiden could not prepare the chat ledger."))?;
        Ok(Self { deps, cursor_secret, snapshots: Mutex::new(VecDeque::new()), idempotency, claims: Arc::default() })
    }

    fn now(&self) -> i64 {
        (self.deps.now)()
    }

    fn chat(&self, chat_id: &str) -> HostResult<Object> {
        let id = safe_id(chat_id, "chat")?;
        match self.deps.store.get(&id)? {
            Some(chat) if chat.get("id").and_then(Value::as_str) == Some(id.as_str()) => Ok(chat),
            _ => Err(not_found_chat()),
        }
    }

    /// `classify(chatId)`: the chat's surface, without reading its transcript.
    pub fn classify(&self, chat_id: &str) -> HostResult<Classification> {
        let id = safe_id(chat_id, "chat")?;
        let metadata = self.deps.store.list_all()?;
        let meta = metadata
            .iter()
            .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
            .ok_or_else(not_found_chat)?;
        let surface = aiden_chats::contracts::chat_surface(meta);
        if !matches!(surface, "regular" | "bot" | "assistant") {
            return Err(not_found_chat());
        }
        Ok(Classification { bot_id: meta.get("botId").and_then(Value::as_str).map(str::to_owned) })
    }

    /// `list(workspaceId?)`.
    pub fn list(&self, workspace_id: Option<&str>) -> HostResult<Value> {
        if let Some(workspace_id) = workspace_id {
            safe_id(workspace_id, "workspace")?;
        }
        let mut chats = Vec::new();
        for entry in self.deps.store.list_regular(workspace_id)? {
            let Some(id) = entry.get("id").and_then(Value::as_str) else { continue };
            chats.push(project_chat(&self.chat(id)?)?);
        }
        let mut out = Object::new();
        out.insert("chats", Value::Array(chats));
        Ok(Value::Object(out))
    }

    /// `get(chatId)`.
    pub fn get(&self, chat_id: &str) -> HostResult<Value> {
        project_chat(&self.chat(chat_id)?)
    }

    /// `messagesWindow(chatId, input)`.
    pub fn messages_window(&self, chat_id: &str, before: Option<&str>, limit: u32) -> HostResult<Value> {
        project_messages_window(&self.chat(chat_id)?, before, limit)
    }

    fn active_chat_ids(&self, ids: &[String]) -> (HashSet<String>, HashSet<String>) {
        let active = ids.iter().filter(|id| self.deps.turns.is_busy(id)).cloned().collect();
        let approvals =
            ids.iter().filter(|id| self.deps.streams.pending_approval_for_chat(id).is_some()).cloned().collect();
        (active, approvals)
    }

    fn freeze(&self, rows: Vec<Object>) -> Vec<Value> {
        let ids: Vec<String> =
            rows.iter().filter_map(|r| r.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
        let (active, approvals) = self.active_chat_ids(&ids);
        rows.into_iter()
            .map(|mut row| {
                let id = row.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let last_assistant_at = row.remove("lastAssistantAt").and_then(|v| v.as_f64());
                row.remove("lastAssistantSequence");
                let failed = row.remove("lastAssistantFailed") == Some(Value::Bool(true));
                let row_state = if approvals.contains(&id) {
                    "needs_approval"
                } else if active.contains(&id) {
                    "working"
                } else {
                    "idle"
                };
                if failed {
                    row.insert("lastRunFailed", true.into());
                }
                row.insert("titlePending", false.into());
                row.insert("activity", if active.contains(&id) { "active" } else { "idle" }.into());
                row.insert("rowState", row_state.into());
                row.insert("unread", false.into());
                if let Some(at) = last_assistant_at.and_then(iso_time) {
                    row.insert("lastAssistantAt", at.into());
                }
                Value::Object(row)
            })
            .collect()
    }

    fn prune(&self, snapshots: &mut VecDeque<Snapshot>, now: Option<i64>) {
        if let Some(now) = now {
            snapshots.retain(|s| s.expires_at > now);
        }
        while snapshots.len() > MAX_SUMMARY_SNAPSHOTS {
            snapshots.pop_front();
        }
    }

    fn sign(&self, encoded: &str) -> Vec<u8> {
        let mut mac = match hmac::Hmac::<sha2::Sha256>::new_from_slice(&self.cursor_secret) {
            Ok(mac) => mac,
            Err(_) => return Vec::new(),
        };
        mac.update(encoded.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }

    fn encode_cursor(&self, snapshot_id: &str, expires_at: i64, offset: usize) -> String {
        let payload = aiden_json::json!({
            "v": 1,
            "snapshotId": snapshot_id,
            "offset": offset as f64,
            "expiresAt": expires_at as f64,
        });
        let encoded = b64url(aiden_json::to_string(&payload).as_bytes());
        let signature = b64url(&self.sign(&encoded));
        format!("cur_{encoded}.{signature}")
    }

    fn decode_cursor(&self, value: &str) -> HostResult<(String, usize)> {
        if value.len() > aiden_remote_proto::CHAT_SUMMARY_MAX_CURSOR_LENGTH {
            return Err(cursor_invalid());
        }
        let body = value.strip_prefix("cur_").ok_or_else(cursor_invalid)?;
        let (encoded, signature) = body.split_once('.').ok_or_else(cursor_invalid)?;
        let b64 = |s: &str| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !(1..=384).contains(&encoded.len()) || !b64(encoded) || signature.len() != 43 || !b64(signature) {
            return Err(cursor_invalid());
        }
        let expected = self.sign(encoded);
        let supplied =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(signature).map_err(|_| cursor_invalid())?;
        if supplied.len() != expected.len()
            || b64url(&supplied) != signature
            || !aiden_remote_crypto::constant_time_eq(&supplied, &expected)
        {
            return Err(cursor_invalid());
        }
        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded).map_err(|_| cursor_invalid())?;
        let text = String::from_utf8(decoded).map_err(|_| cursor_invalid())?;
        let parsed = aiden_json::parse(&text).map_err(|_| cursor_invalid())?;
        let record = parsed.as_object().ok_or_else(cursor_invalid)?;
        let mut keys: Vec<&str> = record.keys().map(String::as_str).collect();
        keys.sort_unstable();
        if keys != ["expiresAt", "offset", "snapshotId", "v"] {
            return Err(cursor_invalid());
        }
        let now = self.now();
        let mut snapshots = lock(&self.snapshots);
        self.prune(&mut snapshots, Some(now));
        let safe = |v: Option<&Value>| v.and_then(Value::as_f64).filter(|n| n.fract() == 0.0 && n.abs() < 9e15);
        let snapshot_id = record.get("snapshotId").and_then(Value::as_str).unwrap_or_default();
        let offset = safe(record.get("offset"));
        let expires_at = safe(record.get("expiresAt"));
        let id_ok = snapshot_id.len() == 24 && b64(snapshot_id);
        let (Some(offset), Some(expires_at), true, Some(1.0)) =
            (offset, expires_at, id_ok, record.get("v").and_then(Value::as_f64))
        else {
            return Err(cursor_expired());
        };
        if offset < 1.0 || expires_at as i64 <= now {
            return Err(cursor_expired());
        }
        let snapshot = snapshots.iter().find(|s| s.id == snapshot_id).ok_or_else(cursor_expired)?;
        if snapshot.expires_at != expires_at as i64 || offset as usize > snapshot.summaries.len() {
            return Err(cursor_expired());
        }
        Ok((snapshot_id.to_owned(), offset as usize))
    }

    /// `listSummaries(limit, cursor?)`.
    pub fn list_summaries(&self, limit: u32, cursor: Option<&str>) -> HostResult<Value> {
        if !(1..=aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT).contains(&limit) {
            return Err(HostError::service(
                ErrorCode::InvalidRequest,
                format!("The chat summary limit must be between 1 and {}.", aiden_remote_proto::CHAT_SUMMARY_MAX_LIMIT),
                400,
            ));
        }
        let limit = limit as usize;
        let (snapshot_id, offset) = match cursor {
            Some(cursor) => self.decode_cursor(cursor)?,
            None => {
                let summaries = self.freeze(safe_summary_rows(&self.deps.store.list_summary_metadata()?));
                let id = b64url(&self.deps.random.bytes(18).map_err(|_| HostError::msg("randomness"))?);
                let now = self.now();
                let mut snapshots = lock(&self.snapshots);
                self.prune(&mut snapshots, Some(now));
                snapshots.push_back(Snapshot {
                    id: id.clone(),
                    expires_at: now + SUMMARY_CURSOR_TTL_MS,
                    summaries,
                    pages: Vec::new(),
                });
                (id, 0)
            }
        };
        let current_ids: Option<HashSet<String>> = match cursor {
            Some(_) => Some(
                self.deps
                    .store
                    .list_summary_metadata()?
                    .iter()
                    .filter_map(safe_summary_metadata)
                    .filter_map(|row| row.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect(),
            ),
            None => None,
        };
        let mut snapshots = lock(&self.snapshots);
        let position = snapshots.iter().position(|s| s.id == snapshot_id).ok_or_else(cursor_expired)?;
        let page_key = format!("{offset}:{limit}");
        let (page, expires_at) = {
            let snapshot = &mut snapshots[position];
            let cached = snapshot.pages.iter().find(|(key, _)| *key == page_key).map(|(_, page)| page.clone());
            let page = match cached {
                Some(page) => page,
                None => {
                    let page = match &current_ids {
                        None => {
                            let next = snapshot.summaries.len().min(offset + limit);
                            Page {
                                summaries: snapshot.summaries[offset.min(next)..next].to_vec(),
                                next_offset: (next < snapshot.summaries.len()).then_some(next),
                            }
                        }
                        Some(current) => {
                            let has =
                                |v: &Value| v.get("id").and_then(Value::as_str).is_some_and(|id| current.contains(id));
                            let mut summaries = Vec::new();
                            let mut next = offset;
                            while next < snapshot.summaries.len() && summaries.len() < limit {
                                let summary = &snapshot.summaries[next];
                                next += 1;
                                if has(summary) {
                                    summaries.push(summary.clone());
                                }
                            }
                            let more = snapshot.summaries[next..].iter().any(has);
                            Page { summaries, next_offset: more.then_some(next) }
                        }
                    };
                    snapshot.pages.push((page_key, page.clone()));
                    page
                }
            };
            (page, snapshot.expires_at)
        };
        // A one-page first read keeps no snapshot.
        if cursor.is_none() && page.next_offset.is_none() {
            snapshots.remove(position);
        }
        self.prune(&mut snapshots, None);
        drop(snapshots);
        let mut out = Object::new();
        out.insert("summaries", Value::Array(page.summaries));
        if let Some(next) = page.next_offset {
            out.insert("nextCursor", self.encode_cursor(&snapshot_id, expires_at, next).into());
        }
        Ok(Value::Object(out))
    }

    async fn execute(
        &self,
        scope: OperationScope,
        input: Value,
        action: impl Future<Output = Result<Value, ActionError>>,
    ) -> HostResult<Value> {
        self.idempotency.execute(&scope, &input, action).await.map_err(ledger_error)
    }

    /// `resolve(providerId?, modelId?)` over the projected catalog.
    pub fn resolve(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
    ) -> HostResult<(String, String, Vec<String>)> {
        let unavailable = || {
            HostError::service(
                ErrorCode::InvalidRequest,
                "Choose a configured Aiden provider and model before starting this turn.",
                400,
            )
        };
        let projection = self.deps.models.list().map_err(|_| unavailable())?;
        let providers = projection.get("providers").and_then(Value::as_array).cloned().unwrap_or_default();
        let defaults = projection.get("defaults");
        let default_provider = defaults.and_then(|d| d.get("providerId")).and_then(Value::as_str);
        let default_model = defaults.and_then(|d| d.get("modelId")).and_then(Value::as_str);
        let wanted_provider = provider_id.or(default_provider).ok_or_else(unavailable)?;
        let provider = providers
            .iter()
            .find(|p| p.get("id").and_then(Value::as_str) == Some(wanted_provider))
            .ok_or_else(unavailable)?;
        let wanted_model = model_id.or(default_model).ok_or_else(unavailable)?;
        let model = provider
            .get("models")
            .and_then(Value::as_array)
            .and_then(|models| models.iter().find(|m| m.get("id").and_then(Value::as_str) == Some(wanted_model)))
            .ok_or_else(unavailable)?;
        let levels = model
            .get("thinkingLevels")
            .and_then(Value::as_array)
            .map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        Ok((wanted_provider.to_owned(), wanted_model.to_owned(), levels))
    }

    /// `create(deviceId, key, input)`.
    pub async fn create(&self, device_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let parsed = parse_create(input)?;
        let canonical = parsed.canonical();
        let scope = OperationScope::new(device_id, "POST /chats", "chat-registry", key);
        self.execute(scope, canonical, async {
            let selection = if parsed.provider_id.is_some() || parsed.model_id.is_some() {
                Some(
                    self.resolve(parsed.provider_id.as_deref(), parsed.model_id.as_deref())
                        .map_err(ActionError::Failed)?,
                )
            } else {
                None
            };
            let created = self
                .deps
                .store
                .create(
                    &parsed.workspace_id,
                    selection.as_ref().map(|s| s.0.as_str()),
                    selection.as_ref().map(|s| s.1.as_str()),
                )
                .map_err(|_| {
                    ActionError::Failed(HostError::service(
                        ErrorCode::InternalError,
                        "Aiden could not create the chat.",
                        500,
                    ))
                })?;
            project_chat(&created).map_err(ActionError::Failed)
        })
        .await
    }

    /// `startTurn(deviceId, chatId, key, input)`.
    pub async fn start_turn(&self, device_id: &str, chat_id: &str, key: &str, input: &Value) -> HostResult<Value> {
        let parsed = parse_turn(input)?;
        let resource = safe_id(chat_id, "chat")?;
        let scope = OperationScope::new(device_id, "POST /chats/{id}/turns", &resource, key);
        self.execute(scope, parsed.canonical(), async {
            let failed = ActionError::Failed;
            let chat = self.chat(chat_id).map_err(failed)?;
            let requested_provider = parsed.provider_id.clone().or_else(|| str_of(&chat, "providerId"));
            let requested_model = parsed.model_id.clone().or_else(|| str_of(&chat, "model"));
            let (provider_id, model_id, levels) =
                self.resolve(requested_provider.as_deref(), requested_model.as_deref()).map_err(failed)?;
            if let Some(level) = &parsed.thinking_level
                && !levels.is_empty()
                && !levels.contains(level)
            {
                return Err(ActionError::Failed(HostError::service(
                    ErrorCode::InvalidRequest,
                    "That thinking level is unavailable.",
                    400,
                )));
            }
            let turn_id = format!("turn_{}", (self.deps.uuid)());
            let stream_id = format!("stream_{}", (self.deps.uuid)());
            let owner = self.deps.streams.create(device_id, &stream_id, chat_id, &turn_id).map_err(failed)?;
            let busy = || {
                HostError::service(ErrorCode::TurnAlreadyActive, "This chat already has a response in progress.", 409)
            };
            // Held through the append and the runner's start, then released: by then the
            // runner itself reports the chat busy.
            let claim = TurnClaim::try_new(&self.claims, chat_id);
            if claim.is_none() || self.deps.turns.is_busy(chat_id) {
                self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                return Err(ActionError::Failed(busy()));
            }
            let message_id = format!("message_{}", (self.deps.uuid)());
            let created_at = self.now();
            let message = aiden_json::json!({
                "id": message_id.as_str(),
                "role": "user",
                "content": parsed.text.as_str(),
                "createdAt": created_at as f64,
            });
            let saved = match self.deps.store.append(chat_id, &message, &provider_id, &model_id) {
                Ok(saved) => saved,
                Err(error) => {
                    self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                    return Err(ActionError::Failed(error));
                }
            };
            let start = TurnStart {
                device_id: device_id.to_owned(),
                chat_id: chat_id.to_owned(),
                stream_id: stream_id.clone(),
                turn_id: turn_id.clone(),
                text: parsed.text.clone(),
                provider_id,
                model_id,
                thinking_level: parsed.thinking_level.clone(),
                owner,
            };
            match self.deps.turns.start(start).await {
                Ok(()) => {
                    self.deps.streams.mark_running(device_id, &stream_id).ok();
                }
                Err(refusal) => {
                    self.deps.streams.mark_start_error(device_id, &stream_id).ok();
                    return Err(ActionError::Failed(match refusal {
                        TurnRefusal::Busy => busy(),
                        TurnRefusal::Failed(message) => HostError::service(ErrorCode::InternalError, message, 500),
                    }));
                }
            }
            drop(claim);
            let messages = saved.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
            let stored = messages
                .iter()
                .rev()
                .filter_map(Value::as_object)
                .find(|m| m.get("id").and_then(Value::as_str) == Some(message_id.as_str()))
                .cloned()
                .unwrap_or_else(|| message.as_object().cloned().unwrap_or_default());
            let mut out = Object::new();
            out.insert("turnId", turn_id.into());
            out.insert("streamId", stream_id.into());
            out.insert("status", "accepted".into());
            out.insert("message", Value::Object(project_message(&saved, &stored)));
            Ok(Value::Object(out))
        })
        .await
    }
}

fn str_of(object: &Object, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

struct ParsedCreate {
    workspace_id: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    no_workspace: bool,
}

impl ParsedCreate {
    fn canonical(&self) -> Value {
        let mut out = Object::new();
        out.insert("workspaceId", self.workspace_id.as_str().into());
        if let Some(p) = &self.provider_id {
            out.insert("providerId", p.as_str().into());
        }
        if let Some(m) = &self.model_id {
            out.insert("model", m.as_str().into());
        }
        if self.no_workspace {
            out.insert("noWorkspace", true.into());
        }
        Value::Object(out)
    }
}

fn bounded_string(value: Option<&Value>, maximum: usize) -> Option<String> {
    let text = value?.as_str()?;
    (!text.is_empty() && text.chars().count() <= maximum).then(|| text.to_owned())
}

fn has_exact_keys(record: &Object, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|k| record.contains_key(k))
        && record.keys().all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
}

fn parse_create(input: &Value) -> HostResult<ParsedCreate> {
    let invalid = || HostError::service(ErrorCode::InvalidRequest, "The chat creation request is invalid.", 400);
    let record = input.as_object().ok_or_else(invalid)?;
    if !has_exact_keys(record, &["workspaceId"], &["providerId", "modelId", "noWorkspace"]) {
        return Err(invalid());
    }
    let workspace_id = bounded_string(record.get("workspaceId"), 128).ok_or_else(invalid)?;
    let no_workspace = match record.get("noWorkspace") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err(invalid()),
    };
    let optional = |key: &str| -> HostResult<Option<String>> {
        match record.get(key) {
            None => Ok(None),
            some => bounded_string(some, 256).map(Some).ok_or_else(invalid),
        }
    };
    Ok(ParsedCreate {
        workspace_id: safe_id(&workspace_id, "workspace")?,
        provider_id: optional("providerId")?,
        model_id: optional("modelId")?,
        no_workspace,
    })
}

struct ParsedTurn {
    text: String,
    provider_id: Option<String>,
    model_id: Option<String>,
    thinking_level: Option<String>,
}

impl ParsedTurn {
    fn canonical(&self) -> Value {
        let mut out = Object::new();
        out.insert("text", self.text.as_str().into());
        if let Some(p) = &self.provider_id {
            out.insert("providerId", p.as_str().into());
        }
        if let Some(m) = &self.model_id {
            out.insert("modelId", m.as_str().into());
        }
        if let Some(t) = &self.thinking_level {
            out.insert("thinkingLevel", t.as_str().into());
        }
        Value::Object(out)
    }
}

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

fn parse_turn(input: &Value) -> HostResult<ParsedTurn> {
    let invalid = || {
        HostError::service(
            ErrorCode::InvalidRequest,
            "The turn must contain bounded text or valid attachment references.",
            400,
        )
    };
    let record = input.as_object().ok_or_else(invalid)?;
    if !has_exact_keys(
        record,
        &["text"],
        &["providerId", "modelId", "thinkingLevel", "attachmentIds", "skill", "saveSelection"],
    ) {
        return Err(invalid());
    }
    let text = record.get("text").and_then(Value::as_str).ok_or_else(invalid)?;
    if text.chars().count() > 200_000 || text.trim().is_empty() {
        return Err(invalid());
    }
    // v0.1 serves no uploads, so no attachment reference can be valid.
    if record.contains_key("attachmentIds") {
        return Err(invalid());
    }
    if record.get("saveSelection").is_some_and(|v| !matches!(v, Value::Bool(_))) {
        return Err(invalid());
    }
    if record.contains_key("skill") {
        // No device holds `skills:invoke` on a v0.1 host.
        return Err(crate::devices::capability_denied());
    }
    let optional = |key: &str| -> HostResult<Option<String>> {
        match record.get(key) {
            None => Ok(None),
            some => bounded_string(some, 256).map(Some).ok_or_else(invalid),
        }
    };
    let thinking_level = match record.get("thinkingLevel") {
        None => None,
        Some(Value::String(level)) if THINKING_LEVELS.contains(&level.as_str()) => Some(level.as_str().to_owned()),
        Some(_) => return Err(invalid()),
    };
    Ok(ParsedTurn {
        text: text.to_owned(),
        provider_id: optional("providerId")?,
        model_id: optional("modelId")?,
        thinking_level,
    })
}

/// `new Date(at).toISOString()` for a safe, non-negative timestamp.
pub fn iso_time(at: f64) -> Option<String> {
    if !at.is_finite() || at.fract() != 0.0 || at < 0.0 || at > 9_007_199_254_740_991.0 {
        return None;
    }
    aiden_remote_proto::time::iso_millis(at as i64)
}

fn iso_of(value: Option<&Value>) -> String {
    value.and_then(Value::as_f64).and_then(iso_time).unwrap_or_default()
}

/// `boundedUnicodeScalarPrefix(value, maximum)`.
pub fn bounded_scalar_prefix(value: &str, maximum: usize) -> String {
    value.chars().take(maximum).collect()
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn workspace_of(chat: &Object) -> String {
    chat.get("workspaceId").and_then(Value::as_str).unwrap_or(DEFAULT_WORKSPACE_ID).to_owned()
}

/// `safeSummaryMetadata(meta)`.
fn safe_summary_metadata(meta: &Object) -> Option<Object> {
    let workspace_id = workspace_of(meta);
    let id = meta.get("id").and_then(Value::as_str)?;
    let created = meta.get("createdAt").and_then(Value::as_f64)?;
    let updated = meta.get("updatedAt").and_then(Value::as_f64)?;
    let (created_iso, updated_iso) = (iso_ms(created)?, iso_ms(updated)?);
    if aiden_chats::contracts::chat_surface(meta) != "regular"
        || !is_safe_id(id)
        || !is_safe_id(&workspace_id)
        || updated < created
    {
        return None;
    }
    let mut row = Object::new();
    row.insert("id", id.into());
    row.insert("workspaceId", workspace_id.into());
    row.insert(
        "title",
        bounded_scalar_prefix(meta.get("title").and_then(Value::as_str).unwrap_or_default(), 1_024).into(),
    );
    row.insert("createdAt", created_iso.into());
    row.insert("updatedAt", updated_iso.into());
    row.insert("revision", aiden_chats::summary_revision::chat_summary_revision(meta).into());
    if let Some(at) = meta.get("lastAssistantAt").and_then(Value::as_f64).filter(|n| n.fract() == 0.0) {
        row.insert("lastAssistantAt", at.into());
        if let Some(seq) = meta.get("lastAssistantSequence") {
            row.insert("lastAssistantSequence", seq.clone());
        }
        if let Some(message) = meta.get("lastAssistantMessageId").and_then(Value::as_str).filter(|m| is_safe_id(m)) {
            row.insert("lastAssistantMessageId", message.into());
        }
        if meta.get("lastAssistantFailed") == Some(&Value::Bool(true)) {
            row.insert("lastAssistantFailed", true.into());
        }
    }
    Some(row)
}

/// A finite date (any sign) as ISO, like `new Date(ms).toISOString()` within range.
fn iso_ms(ms: f64) -> Option<String> {
    if !ms.is_finite() {
        return None;
    }
    aiden_remote_proto::time::iso_millis(ms.trunc() as i64)
}

/// `safeSummaryRows(metadata)`: newest first, then by id.
fn safe_summary_rows(metadata: &[Object]) -> Vec<Object> {
    let mut rows: Vec<Object> = metadata.iter().filter_map(safe_summary_metadata).collect();
    rows.sort_by(|left, right| {
        let updated = |o: &Object| o.get("updatedAt").and_then(Value::as_str).unwrap_or_default().to_owned();
        let id = |o: &Object| o.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        updated(right).cmp(&updated(left)).then_with(|| id(left).cmp(&id(right)))
    });
    rows
}

fn visible_messages(chat: &Object) -> Vec<Object> {
    chat.get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter_map(Value::as_object)
                .filter(|m| matches!(m.get("role").and_then(Value::as_str), Some("user" | "assistant")))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

fn projected_attachment_id(value: &str) -> String {
    if (1..=256).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        value.to_owned()
    } else {
        format!("legacy_{}", b64url(&sha2::Sha256::digest(value.as_bytes())))
    }
}

fn safe_attachment_name(value: &str) -> String {
    let normalized = value.replace('\\', "/");
    let leaf = normalized.rsplit('/').next().unwrap_or_default();
    let cleaned: String = leaf.chars().filter(|c| (*c as u32) > 0x1f && *c != '\u{7f}').take(255).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() { "Attachment".to_owned() } else { cleaned.to_owned() }
}

fn project_attachments(message: &Object) -> Vec<Value> {
    let attachments =
        aiden_chats::message_fields::safe_stored_attachments(message.get("attachments")).unwrap_or_default();
    attachments
        .iter()
        .filter_map(Value::as_object)
        .map(|a| {
            let kind = a.get("kind").and_then(Value::as_str).unwrap_or("file");
            let mime = a.get("mimeType").and_then(Value::as_str).unwrap_or_default();
            let mime_ok = (1..=120).contains(&mime.len()) && mime.bytes().all(|b| (0x21..=0x7e).contains(&b));
            let mut out = Object::new();
            out.insert("id", projected_attachment_id(a.get("id").and_then(Value::as_str).unwrap_or_default()).into());
            out.insert("name", safe_attachment_name(a.get("name").and_then(Value::as_str).unwrap_or_default()).into());
            out.insert(
                "mimeType",
                if mime_ok {
                    mime.to_owned()
                } else if kind == "image" {
                    "image/unknown".to_owned()
                } else {
                    "text/plain".to_owned()
                }
                .into(),
            );
            out.insert("kind", kind.into());
            out.insert("size", a.get("size").cloned().unwrap_or(Value::from(0.0)));
            Value::Object(out)
        })
        .collect()
}

fn html_artifacts(message: &Object) -> Vec<(String, String)> {
    message
        .get("htmlArtifacts")
        .and_then(Value::as_array)
        .map(|artifacts| {
            artifacts
                .iter()
                .filter_map(|a| Some((a.get("mediaId")?.as_str()?.to_owned(), a.get("title")?.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default()
}

fn visual_title(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let bounded = bounded_scalar_prefix(&collapsed, 120);
    let trimmed = bounded.trim();
    if trimmed.is_empty() { "Visual".to_owned() } else { trimmed.to_owned() }
}

fn project_visuals(message: &Object) -> Vec<Value> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    html_artifacts(message)
        .into_iter()
        .filter(|(id, _)| {
            (1..=256).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
                && seen.insert(id.clone())
        })
        .take(40)
        .map(|(id, title)| {
            aiden_json::json!({ "id": id.as_str(), "kind": "html", "title": visual_title(&title).as_str() })
        })
        .collect()
}

fn stored_timeline(message: &Object, content: &str) -> Option<Value> {
    if message.get("role").and_then(Value::as_str) != Some("assistant") {
        return None;
    }
    aiden_generation_core::timeline::parse_generation_timeline_value(
        message.get("timeline")?,
        Some(utf16_len(content) as f64),
        None,
        &aiden_generation_core::recaps::NoRecaps,
    )
}

/// `projectMessageOutcome`: a stored provider failure first (the phone's failure card), then a
/// failed or cancelled timeline.
fn project_outcome(message: &Object, content: &str) -> Option<Value> {
    if let Some(failure) = aiden_shared::provider_failure::parse_provider_failure_v1(message.get("providerFailure")) {
        return Some(aiden_json::json!({
            "status": "failed",
            "category": failure.category.as_str(),
            "attempts": f64::from(failure.attempts),
            "retryExhausted": failure.retry_exhausted,
        }));
    }
    let status = stored_timeline(message, content)?.get("status").and_then(Value::as_str).map(str::to_owned)?;
    matches!(status.as_str(), "failed" | "cancelled").then(|| aiden_json::json!({ "status": status.as_str() }))
}

fn without_thinking_offsets(timeline: &Value) -> Value {
    let mut timeline = timeline.clone();
    if let Some(steps) = timeline.as_object_mut().and_then(|t| t.get_mut("steps")).and_then(Value::as_array_mut) {
        for step in steps.iter_mut().filter_map(Value::as_object_mut) {
            if step.get("kind").and_then(Value::as_str) == Some("thinking") {
                step.remove("reasoningStartOffset");
                step.remove("reasoningEndOffset");
            }
        }
    }
    timeline
}

fn message_reasoning(chat: &Object, message: &Object) -> Option<String> {
    let reasoning = message.get("reasoning").and_then(Value::as_str)?;
    (!chat.contains_key("botId")
        && message.get("role").and_then(Value::as_str) == Some("assistant")
        && !reasoning.is_empty()
        && utf16_len(reasoning) <= 100_000)
        .then(|| reasoning.to_owned())
}

/// `projectMessage(chat, message)`.
pub fn project_message(chat: &Object, message: &Object) -> Object {
    let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
    let attachments = project_attachments(message);
    let visuals = project_visuals(message);
    let text = bounded_scalar_prefix(content, 200_000);
    let reasoning = message_reasoning(chat, message);
    let outcome = project_outcome(message, content);
    let stored = stored_timeline(message, content);
    let public = stored.map(|t| if reasoning.is_none() { without_thinking_offsets(&t) } else { t });
    let timeline = public.and_then(|t| {
        aiden_generation_core::timeline::parse_generation_timeline_value(
            &t,
            Some(utf16_len(&text) as f64),
            Some(reasoning.as_deref().map_or(0, utf16_len) as f64),
            &aiden_generation_core::recaps::NoRecaps,
        )
    });
    let mut out = Object::new();
    out.insert("id", message.get("id").cloned().unwrap_or(Value::from("")));
    out.insert("role", message.get("role").cloned().unwrap_or(Value::from("user")));
    out.insert("text", text.into());
    if let Some(reasoning) = reasoning {
        out.insert("reasoning", reasoning.into());
    }
    out.insert("createdAt", iso_of(message.get("createdAt")).into());
    if !attachments.is_empty() {
        out.insert("attachments", Value::Array(attachments));
    }
    let artifacts = html_artifacts(message);
    if !artifacts.is_empty() {
        out.insert(
            "htmlArtifacts",
            Value::Array(
                artifacts
                    .iter()
                    .map(|(id, title)| aiden_json::json!({ "id": id.as_str(), "title": title.as_str() }))
                    .collect(),
            ),
        );
    }
    if !visuals.is_empty() {
        out.insert("visuals", Value::Array(visuals));
    }
    if let Some(outcome) = outcome {
        out.insert("outcome", outcome);
    }
    if let Some(timeline) = timeline {
        out.insert("timeline", timeline);
    }
    if message.get("role").and_then(Value::as_str) == Some("user")
        && !message.contains_key("notice")
        && message.get("inputSource").and_then(|s| s.get("kind")).and_then(Value::as_str) == Some("voice")
    {
        out.insert("inputSource", "voice".into());
    }
    out
}

fn null_or(value: Option<Value>) -> Value {
    value.unwrap_or(Value::Null)
}

/// `chatRevision(chat)`: `rev_` + base64url(sha256) of the visible JSON.
pub fn chat_revision(chat: &Object) -> String {
    let provider = str_of(chat, "providerId");
    let model = str_of(chat, "model");
    let has_selection = provider.is_some() && model.is_some();
    let mut visible = Object::new();
    visible.insert("id", chat.get("id").cloned().unwrap_or(Value::Null));
    visible.insert("workspaceId", workspace_of(chat).into());
    if let Some(bot) = chat.get("botId") {
        visible.insert("botId", bot.clone());
    }
    visible.insert("title", chat.get("title").cloned().unwrap_or(Value::Null));
    visible.insert("providerId", if has_selection { provider.map(Value::from) } else { None }.unwrap_or(Value::Null));
    visible.insert("model", if has_selection { model.map(Value::from) } else { None }.unwrap_or(Value::Null));
    if has_selection
        && !chat.contains_key("botId")
        && chat.get("thinkingLevel").and_then(Value::as_str).is_some_and(|l| THINKING_LEVELS.contains(&l))
        && let Some(level) = chat.get("thinkingLevel")
    {
        visible.insert("thinkingLevel", level.clone());
    }
    visible.insert("createdAt", chat.get("createdAt").cloned().unwrap_or(Value::Null));
    visible.insert("updatedAt", chat.get("updatedAt").cloned().unwrap_or(Value::Null));
    let messages = visible_messages(chat)
        .iter()
        .map(|message| {
            let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
            let mut m = Object::new();
            m.insert("id", message.get("id").cloned().unwrap_or(Value::Null));
            m.insert("role", message.get("role").cloned().unwrap_or(Value::Null));
            m.insert("content", content.into());
            m.insert("reasoning", null_or(message_reasoning(chat, message).map(Value::from)));
            m.insert("createdAt", message.get("createdAt").cloned().unwrap_or(Value::Null));
            m.insert("attachments", Value::Array(project_attachments(message)));
            m.insert(
                "htmlArtifacts",
                Value::Array(
                    html_artifacts(message)
                        .iter()
                        .map(|(id, title)| aiden_json::json!({ "id": id.as_str(), "title": title.as_str() }))
                        .collect(),
                ),
            );
            m.insert("visuals", Value::Array(project_visuals(message)));
            m.insert("outcome", null_or(project_outcome(message, content)));
            m.insert("timeline", null_or(stored_timeline(message, content)));
            Value::Object(m)
        })
        .collect();
    visible.insert("messages", Value::Array(messages));
    let digest = sha2::Sha256::digest(aiden_json::to_string(&Value::Object(visible)).as_bytes());
    format!("rev_{}", b64url(&digest))
}

/// `projectChatHeader(chat, options, middle, afterTimestamps)` into `out`.
fn insert_header(out: &mut Object, chat: &Object, middle: Option<(&str, Value)>, after: Option<(&str, Value)>) {
    out.insert("workspaceId", workspace_of(chat).into());
    if let Some(bot) = chat.get("botId") {
        out.insert("botId", bot.clone());
    }
    out.insert(
        "title",
        bounded_scalar_prefix(chat.get("title").and_then(Value::as_str).unwrap_or_default(), 1_024).into(),
    );
    if let (Some(provider), Some(model)) = (str_of(chat, "providerId"), str_of(chat, "model")) {
        out.insert("providerId", provider.into());
        out.insert("modelId", model.into());
        if !chat.contains_key("botId")
            && let Some(level) =
                chat.get("thinkingLevel").and_then(Value::as_str).filter(|l| THINKING_LEVELS.contains(l))
        {
            out.insert("thinkingLevel", level.into());
        }
    }
    if let Some((key, value)) = middle {
        out.insert(key, value);
    }
    out.insert("createdAt", iso_of(chat.get("createdAt")).into());
    out.insert("updatedAt", iso_of(chat.get("updatedAt")).into());
    if let Some((key, value)) = after {
        out.insert(key, value);
    }
}

fn json_len(value: &Value) -> usize {
    aiden_json::to_string(value).len()
}

fn safe_projection_error() -> HostError {
    HostError::service(ErrorCode::InternalError, "Aiden could not safely project this chat.", 500)
}

fn without_reasoning(message: &mut Value) {
    let Some(object) = message.as_object_mut() else { return };
    if object.remove("reasoning").is_some()
        && let Some(timeline) = object.get("timeline").map(without_thinking_offsets)
    {
        object.insert("timeline", timeline);
    }
}

/// `projectAidenRemoteChat(chat)`.
pub fn project_chat(chat: &Object) -> HostResult<Value> {
    let visible = visible_messages(chat);
    if visible.len() > aiden_remote_proto::MAX_CHAT_MESSAGES {
        return Err(HostError::service(
            ErrorCode::PayloadTooLarge,
            "This chat exceeds the Aiden Remote message limit.",
            413,
        ));
    }
    // A lone UTF-16 surrogate is not well-formed text (`boundedText(…, wellFormed)`); its UTF-8
    // view would silently read as U+FFFD, so it fails closed instead.
    let ill_formed = |value: Option<&Value>| matches!(value, Some(Value::String(s)) if s.has_lone_surrogates());
    if ill_formed(chat.get("title"))
        || visible
            .iter()
            .any(|m| ill_formed(m.get("content")) || ill_formed(m.get("reasoning")) || ill_formed(m.get("id")))
    {
        return Err(safe_projection_error());
    }
    let messages: Vec<Value> = visible.iter().map(|m| Value::Object(project_message(chat, m))).collect();
    let mut out = Object::new();
    out.insert("id", chat.get("id").cloned().ok_or_else(safe_projection_error)?);
    insert_header(
        &mut out,
        chat,
        Some(("messages", Value::Array(messages))),
        Some(("revision", chat_revision(chat).into())),
    );
    let mut projection = Value::Object(out);
    let mut bytes = json_len(&projection);
    if bytes > MAX_JSON
        && let Some(messages) =
            projection.as_object_mut().and_then(|p| p.get_mut("messages")).and_then(Value::as_array_mut)
    {
        for message in messages.iter_mut().rev() {
            if bytes <= MAX_JSON {
                break;
            }
            if message.get("reasoning").is_none() {
                continue;
            }
            let before = json_len(message);
            without_reasoning(message);
            bytes -= before - json_len(message);
        }
    }
    if bytes > MAX_JSON {
        return Err(response_too_large());
    }
    // `parseAidenRemoteChatProjection`: a stored field the contract cannot carry fails closed
    // with a bounded error that never echoes it.
    aiden_remote_proto::dto::parse_chat_projection(&projection).map_err(|_| safe_projection_error())?;
    // The TS parser also bounds the selection (`providerId` 256, `modelId` 512 UTF-16 units),
    // which `parse_chat_projection` does not yet check.
    let within = |key: &str, maximum: usize| {
        projection.get(key).and_then(Value::as_str).is_none_or(|v| (1..=maximum).contains(&utf16_len(v)))
    };
    if !within("providerId", 256) || !within("modelId", 512) {
        return Err(safe_projection_error());
    }
    Ok(projection)
}

/// `projectAidenRemoteChatMessagesWindow(chat, input)`.
pub fn project_messages_window(chat: &Object, before: Option<&str>, limit: u32) -> HostResult<Value> {
    let visible = visible_messages(chat);
    let end = match before {
        None => visible.len(),
        Some(before) => {
            visible.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(before)).ok_or_else(|| {
                HostError::service(
                    ErrorCode::RevisionConflict,
                    "That message is no longer in this chat. Reload the newest window.",
                    409,
                )
            })?
        }
    };
    let mut first = end.saturating_sub(limit as usize);
    let mut messages: Vec<Value> =
        visible[first..end].iter().map(|m| Value::Object(project_message(chat, m))).collect();
    let build = |messages: Vec<Value>, has_older: bool| -> Value {
        let mut out = Object::new();
        out.insert("chatId", chat.get("id").cloned().unwrap_or(Value::Null));
        out.insert("revision", chat_revision(chat).into());
        out.insert("messages", Value::Array(messages));
        out.insert("hasOlder", has_older.into());
        insert_header(&mut out, chat, None, None);
        Value::Object(out)
    };
    let mut bytes = json_len(&build(messages.clone(), first > 0));
    let mut dropped = 0usize;
    let has_older = first > 0;
    while bytes > MAX_JSON && dropped + 1 < messages.len() {
        bytes -= json_len(&messages[dropped]) + 1;
        if dropped == 0 && !has_older {
            bytes -= 1;
        }
        dropped += 1;
    }
    if dropped > 0 {
        messages.drain(..dropped);
        first += dropped;
    }
    let mut window = build(messages, first > 0);
    if json_len(&window) > MAX_JSON
        && let Some(first_message) = window
            .as_object_mut()
            .and_then(|w| w.get_mut("messages"))
            .and_then(Value::as_array_mut)
            .and_then(|m| m.first_mut())
    {
        without_reasoning(first_message);
    }
    if json_len(&window) > MAX_JSON {
        return Err(HostError::service(
            ErrorCode::PayloadTooLarge,
            "This message exceeds the Aiden Remote JSON limit.",
            413,
        ));
    }
    if let Some(object) = window.as_object_mut() {
        object.insert("hasOlder", (first > 0).into());
    }
    Ok(window)
}

/// The assistant message a finished run saves (the app's sink calls this).
pub fn assistant_message(
    id: &str,
    content: &JsString,
    reasoning: Option<&JsString>,
    timeline: Option<&Value>,
    created_at: i64,
) -> Value {
    let mut message = Object::new();
    message.insert("id", id.into());
    message.insert("role", "assistant".into());
    message.insert("content", Value::String(content.clone()));
    if let Some(reasoning) = reasoning.filter(|r| !r.is_empty()) {
        message.insert("reasoning", Value::String(reasoning.clone()));
    }
    if let Some(timeline) = timeline {
        message.insert("timeline", timeline.clone());
    }
    message.insert("createdAt", Value::from(created_at as f64));
    Value::Object(message)
}
