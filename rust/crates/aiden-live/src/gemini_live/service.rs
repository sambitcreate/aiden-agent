//! Gemini Live service (port of `main/services/gemini-live/service.ts`).
//!
//! Real session ownership over the protocol core: availability, start/stop,
//! display-media bindings, notes, renderer tool results, Computer Use, thread
//! journal records, and event projection to the owning renderer document.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use aiden_json::{Object, Value};

use crate::gemini_live::computer_use_bridge::GeminiLiveComputerUseBridge;
use crate::gemini_live::live_tools::{
    LiveRendererToolBroker, LiveRendererToolOutgoing, LiveToolCall, LiveToolPrepareInput, LiveToolProvider,
    LiveToolRegistry,
};
use crate::gemini_live::protocol::{
    GeminiLiveConnectionError, GeminiLiveConnector, GeminiLiveProtocol, GeminiLiveProtocolErrorCode,
    GeminiLiveProtocolEvent, GeminiLiveProtocolFailure, GeminiLiveProtocolState, LiveConnectError,
};
use crate::signal::{AbortController, AbortSignal};

/// A renderer document that owns a Live session.
pub trait RendererDocumentOwner: Send + Sync {
    /// Owner id.
    fn id(&self) -> u64;
    /// Document id.
    fn document_id(&self) -> String;
    /// Whether the document is destroyed.
    fn is_destroyed(&self) -> bool;
    /// Sends one `assistant-live:event` payload.
    fn send(&self, channel: &str, event: Value);
    /// Subscribes to invalidation; returns a remover.
    fn on_invalidated(&self, listener: Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send>;
}

const MAX_QUEUED_NOTES: usize = 4;
/// Live hears about Aiden at most this often, so a burst cannot crowd out the user.
const NOTE_INTERVAL: Duration = Duration::from_secs(2);

/// The assistant live event channel.
pub const ASSISTANT_LIVE_EVENT_CHANNEL: &str = "assistant-live:event";

/// Reasons Live is unavailable or a start failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeminiLiveStartError {
    /// Reason code.
    pub reason: String,
    /// Fixed safe message.
    pub message: String,
}

impl GeminiLiveStartError {
    /// Creates an error for a reason with its fixed message.
    pub fn new(reason: &str) -> Self {
        let message = match reason {
            "missing_google_credential" => "Connect Google with an API key before starting Live.",
            "google_oauth_unsupported" => "Google OAuth credentials cannot start Live yet.",
            "google_api_key_invalid" => "The saved Google API key is not valid for Live.",
            "live_model_unverified" => "No Google Live model has passed Aiden's production contract probe yet.",
            "aiden_live_disabled" => "Aiden Live is turned off in Settings.",
            "google_live_authentication_failed" => {
                "Google rejected this API key for Live. Check the key's restrictions or replace it in Settings."
            }
            "google_live_quota_exceeded" => {
                "Google Live quota is unavailable for this API key or project. Check its usage tier and billing."
            }
            "google_live_model_unavailable" => {
                "The approved Google Live model is unavailable for this API key or region."
            }
            "google_live_service_unavailable" => "Google Live is temporarily unavailable. Try again shortly.",
            "google_live_configuration_unsupported" => "Google Live rejected Aiden's session configuration.",
            "google_live_network_failed" => {
                "Aiden could not establish a connection to Google Live. Check your network, VPN, or firewall and try again."
            }
            _ => "The Live session could not start.",
        };
        Self { reason: reason.to_owned(), message: message.to_owned() }
    }
}

impl std::fmt::Display for GeminiLiveStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for GeminiLiveStartError {}

/// A start failure before safe projection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LiveStartFailure {
    /// Already safe error.
    Start(GeminiLiveStartError),
    /// Classified connection failure.
    Connection(GeminiLiveConnectionError),
    /// Protocol failure.
    Protocol(GeminiLiveProtocolFailure),
    /// Other detail (never exposed).
    Other(String),
}

/// Collapse connector/provider diagnostics into a fixed safe error.
pub fn safe_gemini_live_start_error(error: LiveStartFailure) -> GeminiLiveStartError {
    match error {
        LiveStartFailure::Start(error) => error,
        LiveStartFailure::Connection(connection) => GeminiLiveStartError::new(match connection.code {
            crate::gemini_live::protocol::GeminiLiveConnectionErrorCode::Authentication => {
                "google_live_authentication_failed"
            }
            crate::gemini_live::protocol::GeminiLiveConnectionErrorCode::Quota => "google_live_quota_exceeded",
            crate::gemini_live::protocol::GeminiLiveConnectionErrorCode::ModelUnavailable => {
                "google_live_model_unavailable"
            }
            crate::gemini_live::protocol::GeminiLiveConnectionErrorCode::ServiceUnavailable => {
                "google_live_service_unavailable"
            }
            crate::gemini_live::protocol::GeminiLiveConnectionErrorCode::UnsupportedConfiguration => {
                "google_live_configuration_unsupported"
            }
            crate::gemini_live::protocol::GeminiLiveConnectionErrorCode::Network => "google_live_network_failed",
        }),
        LiveStartFailure::Protocol(failure) => {
            GeminiLiveStartError::new(if failure.code == GeminiLiveProtocolErrorCode::ConnectTimeout {
                "google_live_network_failed"
            } else {
                "live_start_failed"
            })
        }
        LiveStartFailure::Other(_) => GeminiLiveStartError::new("live_start_failed"),
    }
}

/// Assistant Live availability/status snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssistantLiveSnapshot {
    /// Available.
    pub available: bool,
    /// Reason code.
    pub reason: String,
    /// Approved model.
    pub model: Option<String>,
    /// Screen share allowed for this document.
    pub screen_share_allowed: Option<bool>,
    /// Session id.
    pub session_id: Option<String>,
    /// State (`idle`, `connecting`, `open`, `resuming`, ...).
    pub state: String,
}

impl AssistantLiveSnapshot {
    /// Converts to the renderer's JSON shape.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("available", Value::from(self.available));
        object.insert("reason", Value::from(self.reason.as_str()));
        if let Some(model) = &self.model {
            object.insert("model", Value::from(model.as_str()));
        }
        if let Some(allowed) = self.screen_share_allowed {
            object.insert("screenShareAllowed", Value::from(allowed));
        }
        if let Some(session_id) = &self.session_id {
            object.insert("sessionId", Value::from(session_id.as_str()));
        }
        object.insert("state", Value::from(self.state.as_str()));
        Value::Object(object)
    }
}

/// Metadata journal seam for Live threads.
pub trait LiveThreadJournal: Send + Sync {
    /// Begins a thread record.
    fn begin(&self, id: &str, model: &str, computer_use_enabled: bool);
    /// Finishes a thread record.
    fn finish(&self, id: &str, outcome: &str);
    /// Fallible finish hook (defaults to calling [`Self::finish`] and returning `Ok(())`).
    fn try_finish(&self, id: &str, outcome: &str) -> Result<(), String> {
        self.finish(id, outcome);
        Ok(())
    }
}

/// A credential read from the computer.
#[derive(Clone, PartialEq, Eq)]
pub enum GeminiLiveCredential {
    /// API key.
    ApiKey(String),
    /// OAuth (unsupported).
    OAuth,
    /// Missing.
    Missing,
}

impl std::fmt::Debug for GeminiLiveCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ApiKey(_) => "ApiKey([redacted])",
            Self::OAuth => "OAuth",
            Self::Missing => "Missing",
        })
    }
}

/// Service options.
pub struct GeminiLiveServiceOptions {
    /// Credential read (local only).
    pub read_credential: Arc<dyn Fn() -> BoxFuture<Result<Option<GeminiLiveCredential>, String>> + Send + Sync>,
    /// Persisted Aiden Live switch.
    pub enabled: Option<Arc<dyn Fn() -> BoxFuture<bool> + Send + Sync>>,
    /// Connector for an API key.
    pub create_connector: Arc<dyn Fn(String) -> GeminiLiveConnector + Send + Sync>,
    /// Approved model resolver.
    pub resolve_model: Arc<dyn Fn() -> BoxFuture<Option<String>> + Send + Sync>,
    /// Voice resolver.
    pub resolve_voice: Option<Arc<dyn Fn() -> BoxFuture<Option<String>> + Send + Sync>>,
    /// Screen share gate.
    pub screen_share_enabled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// Display bindings change callback.
    pub on_display_bindings_changed: Option<Arc<dyn Fn(usize) + Send + Sync>>,
    /// Session id generator.
    pub create_session_id: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// Thread journal.
    pub threads: Option<Arc<dyn LiveThreadJournal>>,
    /// Explicit acceptance evidence recorder.
    pub acceptance_evidence: Option<AcceptanceEvidenceFn>,
    /// Analytics event sink (e.g. `voice_used`).
    pub on_analytics: Option<LiveAnalyticsSink>,
    /// Tool provider preparation.
    pub prepare_tools: Option<PrepareLiveToolsFn>,
    /// Computer Use preparation.
    pub prepare_computer_use: Option<PrepareComputerUseFn>,
}

/// Explicit acceptance evidence recorder callback.
pub type AcceptanceEvidenceFn = Arc<dyn Fn(&str) + Send + Sync>;
/// Analytics event sink callback.
pub type LiveAnalyticsSink = Arc<dyn Fn(&str, Value) + Send + Sync>;
/// Tool provider preparation callback.
pub type PrepareLiveToolsFn =
    Arc<dyn Fn(LiveToolPrepareInput) -> BoxFuture<Vec<Arc<dyn LiveToolProvider>>> + Send + Sync>;
/// Computer Use preparation callback.
pub type PrepareComputerUseFn =
    Arc<dyn Fn(ComputerUsePrepareInput) -> BoxFuture<Option<ComputerUsePrepared>> + Send + Sync>;
/// Computer Use result-sink binder callback.
pub type BindComputerUseResultSink = Arc<dyn Fn(Arc<dyn Fn(Value) + Send + Sync>) + Send + Sync>;

type BoxFuture<T> = crate::live_session_bus::BoxFuture<T>;

/// Input to prepare Computer Use.
pub struct ComputerUsePrepareInput {
    /// Authorization token.
    pub authorization: Option<String>,
    /// Thread/session id.
    pub thread_id: String,
    /// Owner.
    pub owner: Arc<dyn RendererDocumentOwner>,
    /// Session id.
    pub session_id: String,
    /// Signal.
    pub signal: AbortSignal,
}

/// Prepared Computer Use bridge.
pub struct ComputerUsePrepared {
    /// Bridge.
    pub bridge: Arc<GeminiLiveComputerUseBridge>,
    /// Tool declarations.
    pub tools: Value,
    /// Binds the send-result sink.
    pub bind_send_result: BindComputerUseResultSink,
}

/// Display binding record.
pub struct GeminiLiveDisplayBindingRecord {
    /// Binding token.
    pub binding_id: String,
    /// Owner key.
    pub document_key: String,
    /// Owner.
    pub owner: Arc<dyn RendererDocumentOwner>,
    /// Source id.
    pub source_id: Option<String>,
    /// Dispose.
    pub dispose: Box<dyn FnOnce() + Send>,
}

struct OwnedSession {
    session_id: String,
    document_key: String,
    owner: Arc<dyn RendererDocumentOwner>,
    abort: AbortController,
    protocol: Option<GeminiLiveProtocol>,
    state: GeminiLiveProtocolState,
    microphone: bool,
    screen: bool,
    display_binding_id: Option<String>,
    model: Option<String>,
    computer_use: Option<Arc<GeminiLiveComputerUseBridge>>,
    tools: Option<Arc<LiveToolRegistry>>,
    renderer_tools: Option<LiveRendererToolBroker>,
    note_queue: Vec<String>,
    note_ids: Vec<u64>,
    note_deliveries: HashMap<u64, tokio::sync::oneshot::Sender<bool>>,
    last_note_at: Option<tokio::time::Instant>,
    note_timer: Option<tokio::task::AbortHandle>,
    resumption_audio: Vec<Vec<u8>>,
    resumption_frame: Option<Vec<u8>>,
    provider_response_recorded: bool,
    dispose_owner: Option<Box<dyn FnOnce() + Send>>,
}

/// A begun thread whose finish has not been written yet.
struct PendingThread {
    session_id: String,
    /// The first outcome reported; later ones only retry it.
    outcome: Option<String>,
    finishing: bool,
}

struct ServiceInner {
    options: GeminiLiveServiceOptions,
    sessions: Mutex<HashMap<String, Arc<Mutex<OwnedSession>>>>,
    display_bindings: Mutex<HashMap<String, GeminiLiveDisplayBindingRecord>>,
    shutting_down: Mutex<bool>,
    note_seq: AtomicU64,
    pending_thread_finalization: Mutex<Vec<PendingThread>>,
}

/// The Gemini Live service.
#[derive(Clone)]
pub struct GeminiLiveService {
    inner: Arc<ServiceInner>,
}

impl GeminiLiveService {
    /// Creates the service.
    pub fn new(options: GeminiLiveServiceOptions) -> Self {
        Self {
            inner: Arc::new(ServiceInner {
                options,
                sessions: Mutex::new(HashMap::new()),
                display_bindings: Mutex::new(HashMap::new()),
                shutting_down: Mutex::new(false),
                note_seq: AtomicU64::new(0),
                pending_thread_finalization: Mutex::new(Vec::new()),
            }),
        }
    }

    fn document_key(owner: &Arc<dyn RendererDocumentOwner>) -> String {
        format!("{}:{}", owner.id(), owner.document_id())
    }

    fn screen_share_allowed(&self) -> bool {
        self.inner.options.screen_share_enabled.as_ref().is_some_and(|enabled| enabled())
    }

    /// Active session ids (for tests and diagnostics).
    pub fn active_session_ids(&self) -> Vec<String> {
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| s.lock().unwrap_or_else(|e| e.into_inner()).session_id.clone())
            .collect()
    }

    /// Sets a session's state (test helper for resumption buffering).
    pub fn set_session_state_for_test(&self, owner: &Arc<dyn RendererDocumentOwner>, state: GeminiLiveProtocolState) {
        if let Some(session) = self.current_session(owner) {
            session.lock().unwrap_or_else(|e| e.into_inner()).state = state;
        }
    }

    /// Returns the buffered resumption audio count and first byte of the oldest chunk (test helper).
    pub fn resumption_audio_snapshot_for_test(&self, owner: &Arc<dyn RendererDocumentOwner>) -> (usize, Option<u8>) {
        if let Some(session) = self.current_session(owner) {
            let st = session.lock().unwrap_or_else(|e| e.into_inner());
            (st.resumption_audio.len(), st.resumption_audio.first().and_then(|c| c.first().copied()))
        } else {
            (0, None)
        }
    }

    /// Simulates a protocol reopen event (test helper).
    pub fn simulate_reopen_for_test(&self, owner: &Arc<dyn RendererDocumentOwner>) {
        if let Some(session) = self.current_session(owner) {
            self.handle_protocol_event(&session, GeminiLiveProtocolEvent::State(GeminiLiveProtocolState::Open));
        }
    }

    /// Binds a display-media document; returns the binding id.
    pub fn bind_display_media(
        &self,
        owner: Arc<dyn RendererDocumentOwner>,
        binding_id: String,
        source_id: Option<String>,
    ) -> Option<String> {
        if *self.inner.shutting_down.lock().unwrap_or_else(|e| e.into_inner())
            || !self.screen_share_allowed()
            || owner.is_destroyed()
        {
            return None;
        }
        let key = Self::document_key(&owner);
        let weak = Arc::downgrade(&self.inner);
        let key_clone = key.clone();
        let remove = owner.on_invalidated(Box::new(move || {
            if let Some(inner) = weak.upgrade() {
                let (removed, left) = {
                    let mut bindings = inner.display_bindings.lock().unwrap_or_else(|e| e.into_inner());
                    (bindings.remove(&key_clone), bindings.len())
                };
                if let Some(record) = removed {
                    (record.dispose)();
                }
                if let Some(cb) = &inner.options.on_display_bindings_changed {
                    cb(left);
                }
            }
        }));
        let mut bindings = self.inner.display_bindings.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = bindings.remove(&key) {
            (old.dispose)();
        }
        let record = GeminiLiveDisplayBindingRecord {
            binding_id: binding_id.clone(),
            document_key: key.clone(),
            owner,
            source_id,
            dispose: remove,
        };
        bindings.insert(key, record);
        drop(bindings);
        if let Some(cb) = &self.inner.options.on_display_bindings_changed {
            cb(self.display_media_binding_count());
        }
        Some(binding_id)
    }

    /// Releases one binding; false when unknown or mismatched.
    pub fn release_display_media(&self, owner: &Arc<dyn RendererDocumentOwner>, binding_id: &str) -> bool {
        let key = Self::document_key(owner);
        let removed = {
            let mut bindings = self.inner.display_bindings.lock().unwrap_or_else(|e| e.into_inner());
            let matches = bindings.get(&key).is_some_and(|entry| entry.binding_id == binding_id);
            if matches { bindings.remove(&key) } else { None }
        };
        if let Some(record) = removed {
            (record.dispose)();
            if let Some(cb) = &self.inner.options.on_display_bindings_changed {
                cb(self.display_media_binding_count());
            }
            true
        } else {
            false
        }
    }

    /// Number of current display bindings.
    pub fn display_media_binding_count(&self) -> usize {
        self.inner.display_bindings.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Whether the exact document has a bound display source.
    pub fn has_display_binding(&self, owner: &Arc<dyn RendererDocumentOwner>) -> bool {
        self.inner.display_bindings.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&Self::document_key(owner))
    }

    fn idle_snapshot(&self, reason: &str, model: Option<String>) -> AssistantLiveSnapshot {
        AssistantLiveSnapshot {
            available: reason == "available",
            reason: reason.to_owned(),
            model,
            screen_share_allowed: Some(self.screen_share_allowed()),
            session_id: None,
            state: "idle".to_owned(),
        }
    }

    fn session_snapshot(&self, session: &OwnedSession, reason: &str) -> AssistantLiveSnapshot {
        AssistantLiveSnapshot {
            available: reason == "available",
            reason: reason.to_owned(),
            model: session.model.clone(),
            screen_share_allowed: Some(self.screen_share_allowed()),
            session_id: Some(session.session_id.clone()),
            state: session.state.as_str().to_owned(),
        }
    }

    /// Current availability for one document.
    pub async fn availability(&self, owner: Arc<dyn RendererDocumentOwner>) -> AssistantLiveSnapshot {
        if let Some(session) = self.current_session(&owner) {
            let state = session.lock().unwrap_or_else(|e| e.into_inner());
            return self.session_snapshot(&state, "available");
        }
        let credential = match (self.inner.options.read_credential)().await {
            Ok(credential) => credential,
            Err(_) => return self.idle_snapshot("google_api_key_invalid", None),
        };
        match credential {
            Some(GeminiLiveCredential::ApiKey(key)) if !key.trim().is_empty() => {}
            Some(GeminiLiveCredential::ApiKey(_)) => return self.idle_snapshot("google_api_key_invalid", None),
            Some(GeminiLiveCredential::OAuth) => return self.idle_snapshot("google_oauth_unsupported", None),
            Some(GeminiLiveCredential::Missing) | None => {
                return self.idle_snapshot("missing_google_credential", None);
            }
        }
        let model = (self.inner.options.resolve_model)().await;
        match model {
            Some(model) => self.idle_snapshot("available", Some(model)),
            None => self.idle_snapshot("live_model_unverified", None),
        }
    }

    fn current_session(&self, owner: &Arc<dyn RendererDocumentOwner>) -> Option<Arc<Mutex<OwnedSession>>> {
        let key = Self::document_key(owner);
        self.inner.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned()
    }

    /// Starts a session for one document.
    pub async fn start(
        &self,
        owner: Arc<dyn RendererDocumentOwner>,
        intent: crate::assistant_live_parse::AssistantLiveStartIntent,
    ) -> Result<AssistantLiveSnapshot, LiveStartFailure> {
        let fail = |reason: &str| LiveStartFailure::Start(GeminiLiveStartError::new(reason));
        if *self.inner.shutting_down.lock().unwrap_or_else(|e| e.into_inner()) {
            return Err(fail("live_start_failed"));
        }
        if owner.is_destroyed() {
            return Err(fail("live_start_failed"));
        }
        if let Some(enabled) = &self.inner.options.enabled
            && !enabled().await
        {
            return Err(fail("aiden_live_disabled"));
        }
        if *self.inner.shutting_down.lock().unwrap_or_else(|e| e.into_inner()) || owner.is_destroyed() {
            return Err(fail("live_start_failed"));
        }
        let screen = intent.screen.unwrap_or(false);
        if screen && (!self.screen_share_allowed() || !self.has_display_binding(&owner)) {
            return Err(fail("live_start_failed"));
        }
        let display_binding_id = if screen {
            self.inner
                .display_bindings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&Self::document_key(&owner))
                .map(|entry| entry.binding_id.clone())
        } else {
            None
        };
        let session_id = match &self.inner.options.create_session_id {
            Some(create) => create(),
            None => random_uuid(),
        };
        let key = Self::document_key(&owner);
        let weak_inner = Arc::downgrade(&self.inner);
        let session_holder: Arc<Mutex<Option<Weak<Mutex<OwnedSession>>>>> = Arc::new(Mutex::new(None));
        let on_event: Arc<dyn Fn(GeminiLiveProtocolEvent) + Send + Sync> = {
            let session_holder = Arc::clone(&session_holder);
            Arc::new(move |event| {
                let session =
                    session_holder.lock().unwrap_or_else(|e| e.into_inner()).clone().and_then(|weak| weak.upgrade());
                let (Some(inner), Some(session)) = (weak_inner.upgrade(), session) else { return };
                let service = GeminiLiveService { inner };
                service.handle_protocol_event(&session, event);
            })
        };
        let session = Arc::new(Mutex::new(OwnedSession {
            session_id: session_id.clone(),
            document_key: key.clone(),
            owner: Arc::clone(&owner),
            abort: AbortController::new(),
            protocol: None,
            state: GeminiLiveProtocolState::Connecting,
            microphone: intent.microphone,
            screen,
            display_binding_id,
            model: None,
            computer_use: None,
            tools: None,
            renderer_tools: None,
            note_queue: Vec::new(),
            note_ids: Vec::new(),
            note_deliveries: HashMap::new(),
            last_note_at: None,
            note_timer: None,
            resumption_audio: Vec::new(),
            resumption_frame: None,
            provider_response_recorded: false,
            dispose_owner: None,
        }));
        *session_holder.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::downgrade(&session));
        // One step, so two starts for a document cannot both believe they replaced the last one.
        let previous = self.inner.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Arc::clone(&session));
        if let Some(previous) = previous {
            self.close_owned_session(&previous, false, "stopped");
        }
        let weak_owner = Arc::downgrade(&self.inner);
        let weak_session = Arc::downgrade(&session);
        let dispose_owner = owner.on_invalidated(Box::new(move || {
            if let (Some(inner), Some(session)) = (weak_owner.upgrade(), weak_session.upgrade()) {
                GeminiLiveService { inner }.close_owned_session(&session, false, "disconnected");
            }
        }));
        session.lock().unwrap_or_else(|e| e.into_inner()).dispose_owner = Some(dispose_owner);

        // Every await below can outlive this session: a stop, a replacement, a withdrawn gate or a
        // navigation must leave nothing running behind it.
        let superseded = || {
            *self.inner.shutting_down.lock().unwrap_or_else(|e| e.into_inner())
                || !self.is_current(&session)
                || session.lock().unwrap_or_else(|e| e.into_inner()).abort.signal().is_aborted()
        };
        let still_current = || if superseded() { Err(fail("live_start_failed")) } else { Ok(()) };

        let prepare = async {
            let credential =
                (self.inner.options.read_credential)().await.map_err(|_| fail("google_api_key_invalid"))?;
            let api_key = match credential {
                Some(GeminiLiveCredential::ApiKey(key)) if !key.trim().is_empty() => key.trim().to_owned(),
                Some(GeminiLiveCredential::ApiKey(_)) => return Err(fail("google_api_key_invalid")),
                Some(GeminiLiveCredential::OAuth) => return Err(fail("google_oauth_unsupported")),
                _ => return Err(fail("missing_google_credential")),
            };
            still_current()?;
            let model = (self.inner.options.resolve_model)().await.ok_or_else(|| fail("live_model_unverified"))?;
            still_current()?;
            session.lock().unwrap_or_else(|e| e.into_inner()).model = Some(model.clone());
            let signal = session.lock().unwrap_or_else(|e| e.into_inner()).abort.signal();
            let computer_use = match &self.inner.options.prepare_computer_use {
                Some(prepare_cu) => {
                    prepare_cu(ComputerUsePrepareInput {
                        authorization: intent.computer_use_authorization.clone(),
                        thread_id: session_id.clone(),
                        owner: Arc::clone(&owner),
                        session_id: session_id.clone(),
                        signal: signal.clone(),
                    })
                    .await
                }
                None => None,
            };
            if superseded() {
                if let Some(prepared) = &computer_use {
                    prepared.bridge.close();
                }
                return Err(fail("live_start_failed"));
            }
            session.lock().unwrap_or_else(|e| e.into_inner()).computer_use =
                computer_use.as_ref().map(|prepared| Arc::clone(&prepared.bridge));
            let renderer_tools = LiveRendererToolBroker::with_defaults(&session_id, {
                let weak = Arc::downgrade(&self.inner);
                let session_weak = Arc::downgrade(&session);
                move |outgoing: LiveRendererToolOutgoing| {
                    let Some(inner) = weak.upgrade() else { return Err("gone".to_owned()) };
                    let Some(session) = session_weak.upgrade() else { return Err("gone".to_owned()) };
                    if !(GeminiLiveService { inner }).is_current(&session) {
                        return Err("gone".to_owned());
                    }
                    let owner = session.lock().unwrap_or_else(|e| e.into_inner()).owner.clone();
                    let payload = match &outgoing {
                        LiveRendererToolOutgoing::ToolRequest { session_id, request_id, name, args } => {
                            Value::from(serde_json::json!({
                                "type": "tool_request", "sessionId": session_id, "requestId": request_id,
                                "name": name, "args": args
                            }))
                        }
                        LiveRendererToolOutgoing::ToolCancel { session_id, request_id } => {
                            Value::from(serde_json::json!({
                                "type": "tool_cancel", "sessionId": session_id, "requestId": request_id
                            }))
                        }
                    };
                    owner.send(ASSISTANT_LIVE_EVENT_CHANNEL, payload);
                    Ok(())
                }
            });
            session.lock().unwrap_or_else(|e| e.into_inner()).renderer_tools = Some(renderer_tools.clone());
            let prepare_input = LiveToolPrepareInput {
                session_id: session_id.clone(),
                signal: signal.clone(),
                renderer: renderer_tools,
            };
            let providers = match &self.inner.options.prepare_tools {
                Some(prepare_tools) => prepare_tools(prepare_input).await,
                None => Vec::new(),
            };
            if superseded() {
                for provider in providers {
                    provider.close();
                }
                return Err(fail("live_start_failed"));
            }
            let mut tool_declarations = Vec::new();
            let mut instructions = Vec::new();
            if !providers.is_empty() {
                let reg = LiveToolRegistry::new(providers, &session_id).map_err(|_| fail("live_start_failed"))?;
                for declaration in reg.function_declarations() {
                    let mut object = Object::new();
                    object.insert("name", Value::from(declaration.name.as_str()));
                    object.insert("description", Value::from(declaration.description.as_str()));
                    if let Some(parameters) = declaration.parameters {
                        object.insert("parametersJsonSchema", parameters);
                    }
                    object.insert("behavior", Value::from(declaration.behavior.as_deref().unwrap_or("NON_BLOCKING")));
                    tool_declarations.push(Value::Object(object));
                }
                instructions = reg.instructions();
                session.lock().unwrap_or_else(|e| e.into_inner()).tools = Some(Arc::new(reg));
            }
            let mut tools_groups = Vec::new();
            if let Some(prepared) = &computer_use
                && let Some(declarations) = prepared.tools.get("functionDeclarations").and_then(Value::as_array)
            {
                let mut group = Object::new();
                group.insert("functionDeclarations", Value::Array(declarations.clone()));
                tools_groups.push(Value::Object(group));
            }
            if !tool_declarations.is_empty() {
                let mut group = Object::new();
                group.insert("functionDeclarations", Value::Array(tool_declarations));
                tools_groups.push(Value::Object(group));
            }
            if let Some(threads) = &self.inner.options.threads {
                self.inner.pending_thread_finalization.lock().unwrap_or_else(|e| e.into_inner()).push(PendingThread {
                    session_id: session_id.clone(),
                    outcome: None,
                    finishing: false,
                });
                threads.begin(&session_id, &model, computer_use.is_some());
            }
            let mut voice = None;
            if let Some(resolve_voice) = &self.inner.options.resolve_voice {
                voice = resolve_voice().await;
            }
            still_current()?;
            let connector = (self.inner.options.create_connector)(api_key);
            let protocol = GeminiLiveProtocol::new(crate::gemini_live::protocol::GeminiLiveProtocolOptions {
                clock: None,
                connect_timeout_ms: None,
                connector,
                idle_timeout_ms: None,
                model: model.clone(),
                on_event,
                signal: Some(signal.clone()),
                tools: if tools_groups.is_empty() { None } else { Some(Value::Array(tools_groups)) },
                instructions,
                voice,
            })
            .map_err(|_| fail("live_start_failed"))?;
            let protocol = Arc::new(protocol);
            if let Some(prepared) = &computer_use {
                let protocol_clone = Arc::clone(&protocol);
                let weak = Arc::downgrade(&self.inner);
                let session_weak = Arc::downgrade(&session);
                (prepared.bind_send_result)(Arc::new(move |response: Value| {
                    if let Some(inner) = weak.upgrade()
                        && let Some(session) = session_weak.upgrade()
                    {
                        let service = GeminiLiveService { inner };
                        let aborted = session.lock().unwrap_or_else(|e| e.into_inner()).abort.signal().is_aborted();
                        if aborted || !service.is_current(&session) {
                            return;
                        }
                        let sent =
                            protocol_clone.send_tool_result(crate::gemini_live::protocol::GeminiLiveToolResult {
                                id: response.get("id").and_then(Value::as_str).unwrap_or("").to_owned(),
                                name: response.get("name").and_then(Value::as_str).unwrap_or("").to_owned(),
                                response: response.get("response").cloned().unwrap_or(Value::Null),
                            });
                        if sent.is_err() {
                            service.close_owned_session(&session, true, "failed");
                        }
                    }
                }));
            }
            session.lock().unwrap_or_else(|e| e.into_inner()).protocol = Some((*protocol).clone());
            protocol.start(&[]).await.map_err(|error| match error {
                LiveConnectError::Protocol(failure) => LiveStartFailure::Protocol(failure),
                LiveConnectError::Connection(error) => LiveStartFailure::Connection(error),
                LiveConnectError::Other(detail) => LiveStartFailure::Other(detail),
            })?;
            if !self.is_current(&session) || owner.is_destroyed() {
                return Err(fail("live_start_failed"));
            }
            let snapshot = {
                let state = session.lock().unwrap_or_else(|e| e.into_inner());
                self.session_snapshot(&state, "available")
            };
            if let Some(on_analytics) = &self.inner.options.on_analytics {
                on_analytics("voice_used", Value::from(serde_json::json!({ "mode": "live", "engine": "cloud" })));
            }
            Ok(snapshot)
        };
        match prepare.await {
            Ok(snapshot) => Ok(snapshot),
            Err(error) => {
                self.close_owned_session(&session, false, "failed");
                // A close that ran while this start was awaiting could not see what it attached since.
                self.release_tools(&session);
                self.finish_thread(&session_id, "failed");
                Err(error)
            }
        }
    }

    fn is_current(&self, session: &Arc<Mutex<OwnedSession>>) -> bool {
        let key = session.lock().unwrap_or_else(|e| e.into_inner()).document_key.clone();
        self.inner
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, session))
    }

    /// Stops the document's session.
    pub async fn stop(&self, owner: Arc<dyn RendererDocumentOwner>) -> AssistantLiveSnapshot {
        if let Some(session) = self.current_session(&owner) {
            if let Some(ev) = &self.inner.options.acceptance_evidence {
                ev("stop_requested");
            }
            self.close_owned_session(&session, false, "stopped");
            if let Some(ev) = &self.inner.options.acceptance_evidence {
                ev("stopped");
            }
        }
        self.idle_snapshot("live_model_unverified", None)
    }

    /// Ends every session when a global gate is withdrawn.
    pub fn stop_all_sessions(&self) {
        let sessions: Vec<Arc<Mutex<OwnedSession>>> =
            self.inner.sessions.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for session in sessions {
            self.close_owned_session(&session, true, "stopped");
        }
    }

    /// Stops sessions (Computer Use withdrawal).
    pub fn revoke_computer_use(&self) {
        self.stop_all_sessions();
    }

    /// Writes a begun thread's outcome once; a failed write stays pending for shutdown.
    fn finish_thread(&self, session_id: &str, outcome: &str) {
        let Some(threads) = &self.inner.options.threads else { return };
        let pending = || self.inner.pending_thread_finalization.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = {
            let mut pending = pending();
            let Some(thread) = pending.iter_mut().find(|thread| thread.session_id == session_id) else { return };
            if std::mem::replace(&mut thread.finishing, true) {
                return;
            }
            thread.outcome.get_or_insert_with(|| outcome.to_owned()).clone()
        };
        let finished = threads.try_finish(session_id, &outcome).is_ok();
        let mut pending = pending();
        if finished {
            pending.retain(|thread| thread.session_id != session_id);
        } else if let Some(thread) = pending.iter_mut().find(|thread| thread.session_id == session_id) {
            thread.finishing = false;
        }
    }

    /// Resolves one renderer tool result.
    pub fn renderer_tool_result(
        &self,
        owner: &Arc<dyn RendererDocumentOwner>,
        session_id: &str,
        request_id: &str,
        response: &Value,
    ) -> bool {
        let Some(session) = self.current_session(owner) else { return false };
        let broker = {
            let state = session.lock().unwrap_or_else(|e| e.into_inner());
            if state.session_id != session_id {
                return false;
            }
            state.renderer_tools.clone()
        };
        broker.is_some_and(|broker| broker.resolve(request_id, response))
    }

    /// Sends a bounded, rate-limited note to Live.
    pub fn send_note(
        &self,
        owner: &Arc<dyn RendererDocumentOwner>,
        session_id: &str,
        text: &str,
        on_delivered: Option<tokio::sync::oneshot::Sender<bool>>,
    ) -> bool {
        let Some(session) = self.current_session(owner) else { return false };
        let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
        if state.session_id != session_id
            || !matches!(state.state, GeminiLiveProtocolState::Open | GeminiLiveProtocolState::Resuming)
        {
            return false;
        }
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.encode_utf16().count() > 2_000 || state.note_queue.len() >= MAX_QUEUED_NOTES {
            return false;
        }
        state.note_queue.push(trimmed.to_owned());
        let note_id = self.inner.note_seq.fetch_add(1, Ordering::SeqCst) + 1;
        state.note_ids.push(note_id);
        if let Some(sender) = on_delivered {
            state.note_deliveries.insert(note_id, sender);
        }
        drop(state);
        self.flush_notes(&session);
        true
    }

    /// Delivery-awaited note.
    pub async fn deliver_note(&self, owner: &Arc<dyn RendererDocumentOwner>, session_id: &str, text: &str) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if !self.send_note(owner, session_id, text, Some(tx)) {
            return false;
        }
        rx.await.unwrap_or(false)
    }

    /// Sends queued notes, one per interval, while the transport is open.
    ///
    /// Sends run without the session lock: a transport that fails at once reports back through
    /// `handle_protocol_event`, which takes it.
    fn flush_notes(&self, session: &Arc<Mutex<OwnedSession>>) {
        loop {
            let (protocol, note, delivery) = {
                let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
                if state.note_timer.is_some() || state.note_queue.is_empty() {
                    return;
                }
                let now = tokio::time::Instant::now();
                if let Some(due) = state.last_note_at.map(|last| last + NOTE_INTERVAL).filter(|due| *due > now) {
                    let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
                    let weak_inner = Arc::downgrade(&self.inner);
                    let weak_session = Arc::downgrade(session);
                    let timer = runtime.spawn(async move {
                        tokio::time::sleep_until(due).await;
                        let (Some(inner), Some(session)) = (weak_inner.upgrade(), weak_session.upgrade()) else {
                            return;
                        };
                        let service = GeminiLiveService { inner };
                        session.lock().unwrap_or_else(|e| e.into_inner()).note_timer = None;
                        if service.is_current(&session) {
                            service.flush_notes(&session);
                        }
                    });
                    state.note_timer = Some(timer.abort_handle());
                    return;
                }
                // While the transport rotates, notes wait for the session to reopen.
                if state.state != GeminiLiveProtocolState::Open {
                    return;
                }
                let Some(protocol) = state.protocol.clone() else { return };
                let note = state.note_queue.remove(0);
                let note_id = state.note_ids.remove(0);
                state.last_note_at = Some(now);
                (protocol, note, state.note_deliveries.remove(&note_id))
            };
            // A note is advisory; a closed transport simply loses it.
            let sent = protocol.send_text(&format!("[Aiden update, not spoken by the user] {note}")).is_ok();
            if let Some(delivery) = delivery {
                let _ = delivery.send(sent).ok();
            }
        }
    }

    /// Sends microphone audio for a session.
    pub fn send_audio(&self, owner: &Arc<dyn RendererDocumentOwner>, session_id: &str, pcm: &[u8]) -> bool {
        let Some(session) = self.current_session(owner) else { return false };
        let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
        if state.session_id != session_id || !state.microphone {
            return false;
        }
        if state.state == GeminiLiveProtocolState::Resuming {
            if state.resumption_audio.len() >= 50 {
                state.resumption_audio.remove(0);
            }
            state.resumption_audio.push(pcm.to_vec());
            return true;
        }
        if state.state != GeminiLiveProtocolState::Open {
            return false;
        }
        let Some(protocol) = state.protocol.clone() else { return false };
        drop(state);
        if protocol.send_audio(pcm).is_ok() {
            true
        } else {
            self.close_owned_session(&session, false, "failed");
            false
        }
    }

    /// Sends a JPEG screen frame for a session.
    pub fn send_frame(&self, owner: &Arc<dyn RendererDocumentOwner>, session_id: &str, jpeg: &[u8]) -> bool {
        let Some(session) = self.current_session(owner) else { return false };
        let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
        if state.session_id != session_id || !state.screen {
            return false;
        }
        if state.state == GeminiLiveProtocolState::Resuming {
            state.resumption_frame = Some(jpeg.to_vec());
            return true;
        }
        if state.state != GeminiLiveProtocolState::Open {
            return false;
        }
        let Some(protocol) = state.protocol.clone() else { return false };
        drop(state);
        if protocol.send_jpeg(jpeg).is_ok() {
            true
        } else {
            self.close_owned_session(&session, false, "failed");
            false
        }
    }

    /// Shuts the service down.
    pub async fn shutdown(&self) {
        if std::mem::replace(&mut *self.inner.shutting_down.lock().unwrap_or_else(|e| e.into_inner()), true) {
            return;
        }
        let bindings: Vec<GeminiLiveDisplayBindingRecord> =
            self.inner.display_bindings.lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, r)| r).collect();
        for record in bindings {
            (record.dispose)();
        }
        if let Some(cb) = &self.inner.options.on_display_bindings_changed {
            cb(0);
        }
        let sessions: Vec<Arc<Mutex<OwnedSession>>> =
            self.inner.sessions.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for session in sessions {
            self.close_owned_session(&session, false, "stopped");
        }
        for _ in 0..4 {
            let pending: Vec<String> = self
                .inner
                .pending_thread_finalization
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|thread| thread.session_id.clone())
                .collect();
            if pending.is_empty() {
                break;
            }
            for id in pending {
                self.finish_thread(&id, "stopped");
            }
        }
    }

    /// Hands over what the microphone and screen produced while the transport rotated, then
    /// marks the session open. New input keeps queueing behind it until then.
    fn reopen(&self, session: &Arc<Mutex<OwnedSession>>) -> Result<(), String> {
        loop {
            let (protocol, audio, frame) = {
                let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
                let audio = std::mem::take(&mut state.resumption_audio);
                let frame = state.resumption_frame.take().filter(|_| state.screen);
                let protocol = state.protocol.clone().filter(|_| !audio.is_empty() || frame.is_some());
                let Some(protocol) = protocol else {
                    state.state = GeminiLiveProtocolState::Open;
                    return Ok(());
                };
                (protocol, audio, frame)
            };
            for chunk in audio {
                protocol.send_audio(&chunk)?;
            }
            if let Some(frame) = frame {
                protocol.send_jpeg(&frame)?;
            }
        }
    }

    fn handle_protocol_event(&self, session: &Arc<Mutex<OwnedSession>>, event: GeminiLiveProtocolEvent) {
        if !self.is_current(session) {
            return;
        }
        let (owner_destroyed, session_id) = {
            let state = session.lock().unwrap_or_else(|e| e.into_inner());
            (state.owner.is_destroyed(), state.session_id.clone())
        };
        if owner_destroyed {
            return;
        }
        match &event {
            GeminiLiveProtocolEvent::FunctionCall { id, name, args } => {
                let (tools, protocol, computer_use) = {
                    let state = session.lock().unwrap_or_else(|e| e.into_inner());
                    (state.tools.clone(), state.protocol.clone(), state.computer_use.clone())
                };
                if let Some(tools) = tools
                    && tools.has(name)
                {
                    let tools_clone = Arc::clone(&tools);
                    let session_clone = Arc::clone(session);
                    let weak = Arc::downgrade(&self.inner);
                    let call_id = id.clone();
                    let call_name = name.clone();
                    let call = LiveToolCall { id: id.clone(), name: name.clone(), args: args.clone() };
                    tokio::spawn(async move {
                        let response = tools_clone.dispatch(call).await;
                        let Some(inner) = weak.upgrade() else { return };
                        let service = GeminiLiveService { inner };
                        if !service.is_current(&session_clone) {
                            return;
                        }
                        if let Some(protocol) = protocol {
                            drop(protocol.send_tool_result(crate::gemini_live::protocol::GeminiLiveToolResult {
                                id: call_id,
                                name: call_name,
                                response,
                            }));
                        }
                    });
                    return;
                }
                if computer_use.is_none() {
                    if let Some(protocol) = protocol {
                        drop(protocol.send_tool_result(crate::gemini_live::protocol::GeminiLiveToolResult {
                            id: id.clone(),
                            name: name.clone(),
                            response: Value::from(serde_json::json!({
                                "ok": false,
                                "error": { "code": "tool_unavailable", "message": "Computer Use is not enabled." }
                            })),
                        }));
                    }
                } else if let Some(computer_use) = computer_use {
                    computer_use.enqueue(LiveToolCall { id: id.clone(), name: name.clone(), args: args.clone() });
                }
                return;
            }
            GeminiLiveProtocolEvent::FunctionCancel { id } => {
                let (tools, computer_use) = {
                    let state = session.lock().unwrap_or_else(|e| e.into_inner());
                    (state.tools.clone(), state.computer_use.clone())
                };
                if let Some(tools) = tools {
                    tools.cancel(id);
                }
                if let Some(computer_use) = computer_use {
                    computer_use.cancel(id);
                }
                return;
            }
            GeminiLiveProtocolEvent::PlaybackFlush => {
                let (tools, computer_use) = {
                    let state = session.lock().unwrap_or_else(|e| e.into_inner());
                    (state.tools.clone(), state.computer_use.clone())
                };
                // Talking over Live revokes action authority before playback is flushed.
                if let Some(computer_use) = computer_use {
                    computer_use.interrupt();
                }
                if let Some(tools) = tools {
                    tools.interrupt();
                }
            }
            GeminiLiveProtocolEvent::Ready => {
                if let Some(ev) = &self.inner.options.acceptance_evidence {
                    ev("ready");
                }
            }
            GeminiLiveProtocolEvent::Audio { .. } => {
                let first = {
                    let mut st = session.lock().unwrap_or_else(|e| e.into_inner());
                    if st.provider_response_recorded {
                        false
                    } else {
                        st.provider_response_recorded = true;
                        true
                    }
                };
                if first && let Some(ev) = &self.inner.options.acceptance_evidence {
                    ev("provider_response");
                }
            }
            GeminiLiveProtocolEvent::State(protocol_state) => {
                if *protocol_state == GeminiLiveProtocolState::Open {
                    if self.reopen(session).is_err() {
                        self.close_owned_session(session, false, "failed");
                        return;
                    }
                    self.flush_notes(session);
                } else {
                    session.lock().unwrap_or_else(|e| e.into_inner()).state = *protocol_state;
                }
                if !self.is_current(session) {
                    return;
                }
                let (snapshot, owner) = {
                    let state = session.lock().unwrap_or_else(|e| e.into_inner());
                    (self.session_snapshot(&state, "available"), Arc::clone(&state.owner))
                };
                let terminal = matches!(
                    protocol_state,
                    GeminiLiveProtocolState::Failed
                        | GeminiLiveProtocolState::Disconnected
                        | GeminiLiveProtocolState::Closed
                );
                owner.send(
                    ASSISTANT_LIVE_EVENT_CHANNEL,
                    Value::from(serde_json::json!({ "type": "snapshot", "snapshot": snapshot.to_value() })),
                );
                if terminal {
                    let outcome = match protocol_state {
                        GeminiLiveProtocolState::Disconnected => "disconnected",
                        GeminiLiveProtocolState::Failed => "failed",
                        _ => "stopped",
                    };
                    // A session whose transport ended keeps no microphone, tools or screen grant.
                    self.close_owned_session(session, false, outcome);
                }
                return;
            }
            _ => {}
        }
        let projected = project_event(&session_id, &event);
        if let Some(projected) = projected {
            let owner = session.lock().unwrap_or_else(|e| e.into_inner()).owner.clone();
            owner.send(ASSISTANT_LIVE_EVENT_CHANNEL, projected);
        }
    }

    /// Closes whatever tool surfaces the session holds: queued actions and approvals first.
    fn release_tools(&self, session: &Arc<Mutex<OwnedSession>>) {
        let (computer_use, tools, renderer_tools) = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            (state.computer_use.take(), state.tools.take(), state.renderer_tools.take())
        };
        if let Some(computer_use) = computer_use {
            computer_use.close();
        }
        if let Some(tools) = tools {
            tools.close();
        }
        if let Some(renderer_tools) = renderer_tools {
            renderer_tools.close();
        }
    }

    fn close_owned_session(&self, session: &Arc<Mutex<OwnedSession>>, notify_renderer: bool, outcome: &str) {
        let key = session.lock().unwrap_or_else(|e| e.into_inner()).document_key.clone();
        let removed = {
            let mut sessions = self.inner.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if sessions.get(&key).is_some_and(|current| Arc::ptr_eq(current, session)) {
                sessions.remove(&key)
            } else {
                None
            }
        };
        let already_aborted = session.lock().unwrap_or_else(|e| e.into_inner()).abort.signal().is_aborted();
        if removed.is_none() && already_aborted {
            return;
        }
        let dispose_owner = session.lock().unwrap_or_else(|e| e.into_inner()).dispose_owner.take();
        if let Some(dispose) = dispose_owner {
            dispose();
        }
        self.release_tools(session);
        let (protocol, display_binding_id, owner) = {
            let mut state = session.lock().unwrap_or_else(|e| e.into_inner());
            state.settle_notes();
            state.state = GeminiLiveProtocolState::Closed;
            state.resumption_audio.clear();
            state.resumption_frame = None;
            (state.protocol.take(), state.display_binding_id.take(), Arc::clone(&state.owner))
        };
        if let Some(binding_id) = display_binding_id {
            self.release_display_media(&owner, &binding_id);
        }
        if notify_renderer && !owner.is_destroyed() {
            let state = session.lock().unwrap_or_else(|e| e.into_inner());
            let snapshot = self.session_snapshot(&state, "available");
            drop(state);
            owner.send(
                ASSISTANT_LIVE_EVENT_CHANNEL,
                Value::from(serde_json::json!({ "type": "snapshot", "snapshot": snapshot.to_value() })),
            );
        }
        let abort = session.lock().unwrap_or_else(|e| e.into_inner()).abort.clone();
        abort.abort();
        if let Some(protocol) = protocol {
            protocol.stop(Some("cancelled"));
        }
        let session_id = session.lock().unwrap_or_else(|e| e.into_inner()).session_id.clone();
        self.finish_thread(&session_id, outcome);
    }
}

/// A random version 4 UUID, as Node's `randomUUID` makes.
fn random_uuid() -> String {
    let mut bytes = crate::random_id_bytes::<16>();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn project_event(session_id: &str, event: &GeminiLiveProtocolEvent) -> Option<Value> {
    match event {
        GeminiLiveProtocolEvent::Ready => {
            Some(Value::from(serde_json::json!({ "type": "ready", "sessionId": session_id })))
        }
        GeminiLiveProtocolEvent::Audio { pcm, sample_rate } => Some(Value::from(serde_json::json!({
            "type": "audio", "sessionId": session_id, "pcm": pcm, "sampleRate": sample_rate
        }))),
        GeminiLiveProtocolEvent::PlaybackFlush => {
            Some(Value::from(serde_json::json!({ "type": "playback_flush", "sessionId": session_id })))
        }
        GeminiLiveProtocolEvent::Caption { direction, r#final, text, finished } => {
            let mut object = Object::new();
            object.insert("type", Value::from("caption"));
            object.insert("sessionId", Value::from(session_id));
            object.insert("direction", Value::from(*direction));
            object.insert("final", Value::from(*r#final));
            object.insert("text", Value::from(text.as_str()));
            if *finished == Some(true) {
                object.insert("finished", Value::from(true));
            }
            Some(Value::Object(object))
        }
        GeminiLiveProtocolEvent::ModelText(text) => Some(Value::from(serde_json::json!({
            "type": "model_text", "sessionId": session_id, "text": text
        }))),
        GeminiLiveProtocolEvent::Turn(state) => Some(Value::from(serde_json::json!({
            "type": "turn", "sessionId": session_id, "state": state
        }))),
        GeminiLiveProtocolEvent::Usage { prompt_tokens, response_tokens, total_tokens } => {
            Some(Value::from(serde_json::json!({
                "type": "usage", "sessionId": session_id,
                "promptTokens": prompt_tokens, "responseTokens": response_tokens, "totalTokens": total_tokens
            })))
        }
        GeminiLiveProtocolEvent::Error { code, message, .. } => Some(Value::from(serde_json::json!({
            "type": "error", "sessionId": session_id, "code": code.as_str(), "message": message
        }))),
        GeminiLiveProtocolEvent::ReconnectRequired { reason } => Some(Value::from(serde_json::json!({
            "type": "reconnect_required", "sessionId": session_id, "reason": reason
        }))),
        _ => None,
    }
}

impl OwnedSession {
    /// Drops queued notes and tells each waiting sender its note was lost.
    fn settle_notes(&mut self) {
        if let Some(timer) = self.note_timer.take() {
            timer.abort();
        }
        for (_, sender) in self.note_deliveries.drain() {
            let _ = sender.send(false).ok();
        }
        self.note_queue.clear();
        self.note_ids.clear();
    }
}
