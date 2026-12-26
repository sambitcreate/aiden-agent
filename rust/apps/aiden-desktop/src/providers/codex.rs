//! ChatGPT / Codex sign-in for the desktop: the service over Pi's encrypted credentials, its
//! sign-in flow, and the one window that flow belongs to (`main/services/provider-registry.ts`,
//! `main/handlers/providers.ts`).
//!
//! Nothing here contacts ChatGPT until the person signs in or sends a Codex request. Requests use
//! SSE: this build has no Codex WebSocket, so `inProcessCodexTransport` always settles on it.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_core::{Clock, EnvSnapshot, IdSource as _, RandomIds};
use aiden_feature_providers::codex::CodexStatus;
use aiden_json::Value;
use aiden_pi_ai::transport::{Client, stream_simple_with_payload};
use aiden_providers::auth_flow::{
    AuthBackend, AuthFailure, AuthFlowCoordinator, AuthFlowDependencies, AuthInteraction, AuthOwner,
    AuthResponseRequest, AuthStartRequest, AuthType, CancelOutcome, LogoutBackend, OpenExternal, RemoveListener,
};
use aiden_providers::codex_auth_session::{
    Answer, CodexAuthDone, CodexAuthError, CodexAuthRequest, CodexAuthSession, CodexAuthSessionApi,
    CodexAuthSessionHandlers, NotificationHandler,
};
use aiden_providers::codex_auth_view_state::{CodexAuthEvent, CodexAuthPrompt};
use aiden_providers::codex_oauth::CodexOAuth;
use aiden_providers::codex_provider::{
    CodexProviderOptions, CodexProviderService, CodexStream, CodexStreamOptions, PiCodexModels,
};
use aiden_providers::pi_catalog_refresh::CredentialStore;
use aiden_providers::pi_remote_catalog::{CancelToken, PiError};
use aiden_providers::provider_list::{
    CodexProviderSnapshot, OPENAI_CODEX_PROVIDER_ID, forward_codex_provider_status_changes,
};

use crate::app::{UiEvent, UiSender};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a ChatGPT sign-in tells the UI thread. `flow` names the attempt, so a late answer of an
/// earlier one changes nothing.
#[derive(Debug, Clone)]
pub enum CodexUiEvent {
    /// The sign-in's view changed by something the person did.
    ViewChanged,
    /// `providers:auth:status-changed`.
    StatusChanged { needs_attention: bool },
    /// `providers:auth:prompt`.
    Prompt(CodexAuthPrompt),
    /// `providers:auth:event`.
    Notice(CodexAuthEvent),
    /// `providers:auth:done`.
    Done { flow: String, cancelled: bool },
    /// `providers:auth:error`.
    Failed { flow: String, message: String },
    /// `providers:auth:start` answered.
    Started { flow: String, ok: bool },
    /// `providers:auth:respond` answered.
    Responded { flow: String, prompt: String, ok: bool },
    /// `providers:auth:cancel` answered; `finishing` means it came too late.
    CancelAnswered { flow: String, result: Result<bool, ()> },
}

type InvalidationListener = Box<dyn Fn() + Send + Sync>;

/// The app's window as the owner of a flow: it hands each notification to the open session.
struct Window {
    next: Mutex<u64>,
    listeners: Mutex<BTreeMap<u64, (String, NotificationHandler)>>,
    invalidation: Arc<Mutex<BTreeMap<u64, InvalidationListener>>>,
    document_id: Mutex<String>,
    closed: AtomicBool,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            next: Mutex::default(),
            listeners: Mutex::default(),
            invalidation: Arc::default(),
            document_id: Mutex::new("main-window".to_owned()),
            closed: AtomicBool::new(false),
        }
    }
}

impl Window {
    fn invalidate_document(&self, next_document_id: Option<&str>) {
        let listeners: Vec<InvalidationListener> =
            std::mem::take(&mut *lock(&self.invalidation)).into_values().collect();
        let next = next_document_id.map(str::to_owned).unwrap_or_else(|| RandomIds.uuid());
        *lock(&self.document_id) = next;
        for listener in listeners {
            listener();
        }
    }

    fn set_document_id(&self, document_id: &str) {
        *lock(&self.document_id) = document_id.to_owned();
    }
}

impl AuthOwner for Window {
    fn id(&self) -> i64 {
        1
    }
    fn document_id(&self) -> String {
        lock(&self.document_id).clone()
    }
    fn is_destroyed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
    fn send(&self, channel: &str, payload: Value) -> Result<(), String> {
        // Handlers unsubscribe while they run, so none is called under the lock.
        let handlers: Vec<NotificationHandler> = lock(&self.listeners)
            .values()
            .filter(|(name, _)| name == channel)
            .map(|(_, handler)| Arc::clone(handler))
            .collect();
        for handler in handlers {
            handler(&payload);
        }
        Ok(())
    }
    fn on_invalidated(&self, listener: Box<dyn Fn() + Send + Sync>) -> RemoveListener {
        let mut next = lock(&self.next);
        *next += 1;
        let id = *next;
        drop(next);
        lock(&self.invalidation).insert(id, listener);
        let invalidation = Arc::clone(&self.invalidation);
        Box::new(move || {
            lock(&invalidation).remove(&id);
        })
    }
}

fn failure(error: &PiError) -> AuthFailure {
    AuthFailure::named(&error.name, error.message.clone())
}

/// `CodexProviderSnapshot` as the flow's JSON status. It never holds a credential.
fn snapshot_value(snapshot: &CodexProviderSnapshot) -> Value {
    let models: Vec<Value> = snapshot.models.iter().map(|model| Value::from(model.id.as_str())).collect();
    aiden_json::json!({
        "id": OPENAI_CODEX_PROVIDER_ID,
        "configured": snapshot.configured,
        "needsAttention": snapshot.needs_attention,
        "models": Value::Array(models),
    })
}

/// `providerAuthBackend("openai-codex", "oauth")`.
struct Backend {
    service: CodexProviderService,
    oauth: CodexOAuth,
}

impl LogoutBackend for Backend {
    fn snapshot(&self) -> Result<Value, AuthFailure> {
        self.service.snapshot().map(|snapshot| snapshot_value(&snapshot)).map_err(AuthFailure::new)
    }
    fn logout(&self) -> Result<(), AuthFailure> {
        self.service.logout().map_err(|error| failure(&error))
    }
    fn committed_fallback(&self) -> Option<Value> {
        Some(snapshot_value(&self.service.committed_logout_snapshot()))
    }
}

impl AuthBackend for Backend {
    fn authenticate(&self, interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
        self.oauth.login(interaction)
    }
    fn commit_credential(&self, credential: Value) -> Result<Option<String>, AuthFailure> {
        self.service.commit_credential(&credential).map(|()| None).map_err(|error| failure(&error))
    }
}

/// Pi's `openai-codex` `streamSimple`: one SSE request, whose HTTP status reaches the service
/// before its body is read.
fn codex_stream(clock: Arc<dyn Clock>) -> Arc<CodexStream> {
    Arc::new(move |model, context, options: &CodexStreamOptions| {
        let mut client = Client::new(Arc::clone(&clock));
        if let Some(hook) = options.on_response.clone() {
            let model = model.clone();
            client = client.with_response_observer(Arc::new(move |status, _headers| hook(status, &model)));
        }
        let request = &options.request;
        let abort = request.abort.clone().unwrap_or_default();
        stream_simple_with_payload(&client, model, context, &request.options, abort, request.on_payload.as_deref())
    })
}

/// What the sign-in needs from the app.
pub struct CodexDependencies {
    /// Pi's encrypted credential store.
    pub credentials: Arc<dyn CredentialStore>,
    /// The ChatGPT sign-in itself.
    pub oauth: CodexOAuth,
    /// Times the waits and dates credentials.
    pub clock: Arc<dyn Clock>,
    /// The environment the app captured at launch.
    pub env: EnvSnapshot,
    /// Ends the Bot replies that the sign-in was checked for.
    pub fence_bots: Arc<dyn Fn() + Send + Sync>,
    /// Opens a checked page in the person's browser.
    pub open_external: Arc<OpenExternal>,
    /// Where notifications go.
    pub ui: UiSender,
}

/// The app's ChatGPT sign-in.
pub struct DesktopCodex {
    /// The service Codex requests and the provider list read.
    pub service: CodexProviderService,
    flow: AuthFlowCoordinator,
    window: Arc<Window>,
    ui: UiSender,
}

impl std::fmt::Debug for DesktopCodex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopCodex").finish_non_exhaustive()
    }
}

impl DesktopCodex {
    /// The service and its flow. Reads and contacts nothing.
    ///
    /// # Errors
    /// Pi has no Codex sign-in.
    pub fn new(dependencies: CodexDependencies) -> Result<Arc<Self>, String> {
        let CodexDependencies { credentials, oauth, clock, env, fence_bots, open_external, ui } = dependencies;
        let models = PiCodexModels {
            credentials: Arc::clone(&credentials),
            oauth: oauth.provider(),
            stream: codex_stream(Arc::clone(&clock)),
        };
        let now = Arc::clone(&clock);
        let options = CodexProviderOptions {
            clock,
            now_ms: Arc::new(move || now.now_ms()),
            env: Arc::new(move || env.clone()),
            ..CodexProviderOptions::default()
        };
        let service = CodexProviderService::new(Arc::new(models), credentials, options)?;
        let status_ui = ui.clone();
        // Listens for as long as the app runs.
        drop(forward_codex_provider_status_changes(
            |listener| service.on_status_change(listener),
            move |_channel, event| {
                let event = CodexUiEvent::StatusChanged { needs_attention: event.needs_attention };
                status_ui.send(UiEvent::Providers(super::Event::Codex(event)));
            },
            move || fence_bots(),
        ));
        let backend = Arc::new(Backend { service: service.clone(), oauth });
        let mut flow = AuthFlowDependencies::new(
            move |id, auth_type| {
                if id != OPENAI_CODEX_PROVIDER_ID {
                    return Err(AuthFailure::new(format!("Unknown built-in provider: {id}")));
                }
                if auth_type != AuthType::OAuth {
                    return Err(AuthFailure::new("ChatGPT / Codex uses its native OAuth sign-in."));
                }
                Ok(Arc::clone(&backend) as Arc<dyn AuthBackend>)
            },
            move |url| open_external(url),
        );
        // Names and codes only; the coordinator has already dropped everything else.
        flow.diagnostic = Arc::new(|diagnostic| {
            eprintln!(
                "Provider authentication {} failed: {} {}",
                diagnostic.operation,
                diagnostic.error_name,
                diagnostic.error_code.as_deref().unwrap_or_default()
            );
        });
        flow.connected = Arc::new(|id, _| super::analytics::report_builtin_signed_in(id));
        Ok(Arc::new(Self { service, flow: AuthFlowCoordinator::new(flow), window: Arc::default(), ui }))
    }

    /// `providers:auth:status`, as the card reads it.
    ///
    /// # Errors
    /// The stored sign-in couldn't be read.
    pub fn status(&self) -> Result<CodexStatus, String> {
        self.service
            .snapshot()
            .map(|snapshot| CodexStatus { configured: snapshot.configured, needs_attention: snapshot.needs_attention })
    }

    /// `providers:logout`.
    ///
    /// # Errors
    /// A sign-in is under way, or the credential was not removed.
    pub fn logout(&self) -> Result<(), String> {
        self.flow.logout(OPENAI_CODEX_PROVIDER_ID).map(|_| ()).map_err(|error| error.0)
    }

    /// `providers:logout` of a built-in provider other than ChatGPT / Codex, whose sign-out is
    /// `backend`. The app has one sign-in or sign-out at a time, and quitting waits for it.
    ///
    /// # Errors
    /// As [`Self::logout`].
    pub(super) fn logout_through(&self, provider_id: &str, backend: Arc<dyn LogoutBackend>) -> Result<(), String> {
        self.flow.logout_through(provider_id, |_| Ok(backend)).map(|_| ()).map_err(|error| error.0)
    }

    /// `createCodexAuthSession`: a session whose notifications reach the UI thread.
    ///
    /// # Errors
    /// The notifications cannot be listened to.
    pub fn session(self: &Arc<Self>, flow: String) -> Result<CodexAuthSession, String> {
        let handlers = Arc::new(Handlers { flow: flow.clone(), ui: self.ui.clone() });
        CodexAuthSession::new(Arc::new(Api(Arc::clone(self))), handlers, flow)
    }

    /// Invalidates the current document/window owner: suppresses and aborts any active sign-in
    /// (preventing a late callback from committing) without permanently disposing the coordinator,
    /// so a reloaded or reopened window can start fresh sign-ins.
    pub fn invalidate_document(&self, next_document_id: Option<&str>) {
        self.window.invalidate_document(next_document_id);
    }

    /// Aligns the auth owner's document id with the window's active document id.
    pub fn set_document_id(&self, document_id: &str) {
        self.window.set_document_id(document_id);
    }

    /// `providerAuthFlow.shutdown()`: ends a sign-in under way and waits for a credential that is
    /// being saved.
    pub fn shutdown(&self) {
        self.window.closed.store(true, Ordering::SeqCst);
        self.flow.shutdown();
    }

    /// `prepareRuntimeModel` with the runtime's abort flag.
    ///
    /// # Errors
    /// What to tell the person.
    pub fn prepare_runtime_model(
        &self,
        id: &str,
        signal: Option<&Arc<AtomicBool>>,
    ) -> Result<aiden_pi_ai::Model, String> {
        let Some(signal) = signal else {
            return self.service.prepare_runtime_model(id, None).map_err(|error| error.to_string());
        };
        // The runtime's flag is a plain atomic; this carries it over to the service's token.
        let token = CancelToken::new();
        let finished = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !finished.load(Ordering::SeqCst) {
                    if signal.load(Ordering::SeqCst) {
                        token.abort();
                        return;
                    }
                    std::thread::park_timeout(std::time::Duration::from_millis(20));
                }
            });
            let prepared = self.service.prepare_runtime_model(id, Some(&token));
            finished.store(true, Ordering::SeqCst);
            prepared.map_err(|error| error.to_string())
        })
    }
}

/// The session's notifications, sent to the UI thread.
struct Handlers {
    flow: String,
    ui: UiSender,
}

impl Handlers {
    fn send(&self, event: CodexUiEvent) {
        self.ui.send(UiEvent::Providers(super::Event::Codex(event)));
    }
}

impl CodexAuthSessionHandlers for Handlers {
    fn on_prompt(&self, prompt: CodexAuthPrompt) {
        self.send(CodexUiEvent::Prompt(prompt));
    }
    fn on_event(&self, event: CodexAuthEvent) {
        self.send(CodexUiEvent::Notice(event));
    }
    fn on_done(&self, done: CodexAuthDone) {
        self.send(CodexUiEvent::Done { flow: self.flow.clone(), cancelled: done.cancelled });
    }
    fn on_error(&self, error: CodexAuthError) {
        self.send(CodexUiEvent::Failed { flow: self.flow.clone(), message: error.message });
    }
}

/// The coordinator as the session reaches it. None of these waits for the sign-in itself.
struct Api(Arc<DesktopCodex>);

fn start_request(request: CodexAuthRequest) -> AuthStartRequest {
    AuthStartRequest { flow_id: request.flow_id, provider_id: request.provider_id, auth_type: AuthType::OAuth }
}

impl CodexAuthSessionApi for Api {
    fn start(&self, request: CodexAuthRequest, answer: Answer<()>) {
        let owner = Arc::clone(&self.0.window) as Arc<dyn AuthOwner>;
        answer(self.0.flow.start(owner, &start_request(request)).map_err(|error| error.0));
    }
    fn respond(&self, request: AuthResponseRequest, answer: Answer<()>) {
        answer(self.0.flow.respond(self.0.window.as_ref(), &request).map_err(|error| error.0));
    }
    fn cancel(&self, request: CodexAuthRequest, answer: Answer<CancelOutcome>) {
        answer(self.0.flow.cancel(self.0.window.as_ref(), &start_request(request)).map_err(|error| error.0));
    }
    fn subscribe(&self, channel: &'static str, handler: NotificationHandler) -> Result<RemoveListener, String> {
        let window = &self.0.window;
        let id = {
            let mut next = lock(&window.next);
            *next += 1;
            *next
        };
        lock(&window.listeners).insert(id, (channel.to_owned(), handler));
        let window = Arc::downgrade(window);
        Ok(Box::new(move || {
            if let Some(window) = window.upgrade() {
                lock(&window.listeners).remove(&id);
            }
        }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use aiden_config::{ConfigRoots, PortableConfigStores, StoreHooks};
    use aiden_core::{FakeClock, Platform, RandomIds, SequentialIds};
    use aiden_json::json;
    use aiden_pi_ai::{AssistantMessageEvent, Context, Message};
    use aiden_providers::local_classifier::LocalClassifierSource as _;
    use aiden_providers::runtime::RuntimeStreamOptions;
    use aiden_testkit::net::{FakeHttp, Response};

    use super::*;
    use crate::app::{AppPaths, LaunchEnv, WakeSlot};
    use crate::bots::inventory_changes::BotInventoryChanges;
    use crate::generation::OriginRedirect;
    use crate::providers::services::{ProviderServices, install_memory_keyring_for_test};
    use crate::turns::generation::{PiRuntime, ProviderBook};

    const NOW: i64 = 1_767_225_600_000;
    const MODEL: &str = "gpt-5.6-sol";
    /// `{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_1"}}` as a JWT.
    const ACCESS: &str = "h.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9hY2NvdW50X2lkIjoiYWNjdF8xIn19.s";

    struct Desk {
        services: ProviderServices,
        book: ProviderBook,
        redirect: OriginRedirect,
        events: Receiver<UiEvent>,
        _profile: tempfile::TempDir,
    }

    /// The app's provider services over an empty profile, with `origin` answered by `server`.
    fn desk(origin: &str, server: &FakeHttp) -> Desk {
        install_memory_keyring_for_test();
        let profile = tempfile::tempdir().unwrap();
        let paths = AppPaths {
            config_dir: profile.path().join("aiden"),
            user_data: profile.path().join("userData"),
            home: profile.path().join("home"),
        };
        for dir in [&paths.config_dir, &paths.user_data, &paths.home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let stores = Arc::new(PortableConfigStores::new(
            ConfigRoots {
                portable: paths.config_dir.clone(),
                user_data: paths.user_data.clone(),
                home: paths.home.clone(),
            },
            StoreHooks::default(),
        ));
        let redirect = OriginRedirect { from: origin.to_owned(), to: server.url().trim_end_matches('/').to_owned() };
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: EnvSnapshot::default(),
            clock: Arc::new(FakeClock::new(NOW)),
            ids: Arc::new(SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 900.0),
            version: "0.1.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::new()),
            redirect: Some(redirect.clone()),
            transcript_image_allow_address: None,
        };
        let (ui, events) = UiSender::channel(WakeSlot::default());
        let book = ProviderBook::default();
        let services = ProviderServices::new(&paths, &env, stores, book.clone(), ui, &BotInventoryChanges::default());
        Desk { services, book, redirect, events, _profile: profile }
    }

    impl Desk {
        fn codex(&self) -> &Arc<DesktopCodex> {
            self.services.codex.as_ref().expect("Pi has a Codex provider")
        }

        fn next(&self) -> CodexUiEvent {
            loop {
                let event = self.events.recv_timeout(Duration::from_secs(20)).expect("an event");
                if let UiEvent::Providers(crate::providers::Event::Codex(event)) = event {
                    return event;
                }
            }
        }

        fn runtime(&self) -> PiRuntime {
            PiRuntime::new(
                Arc::new(FakeClock::new(NOW)),
                self.book.clone(),
                Arc::new(|_| None),
                Some(self.redirect.clone()),
            )
        }

        /// Sends one message the way a Codex chat does and returns every event.
        fn ask(&self) -> Vec<AssistantMessageEvent> {
            let resolved = self.runtime().resolve_runtime(OPENAI_CODEX_PROVIDER_ID, MODEL).expect("signed in");
            let hello: Message =
                aiden_json::from_value(json!({ "role": "user", "content": "Hi", "timestamp": 1 })).unwrap();
            let context = Context { messages: vec![hello], ..Context::default() };
            (resolved.streams)(&resolved.model, &context, &RuntimeStreamOptions::default()).expect("starts").collect()
        }
    }

    fn credential() -> Value {
        json!({ "type": "oauth", "access": ACCESS, "refresh": "refresh-1", "expires": (NOW + 3_600_000) as f64,
            "accountId": "acct_1" })
    }

    #[test]
    fn a_signed_in_chat_streams_with_the_chatgpt_bearer_and_account() {
        let server = FakeHttp::start(|_| {
            let done = json!({ "type": "response.completed", "response": { "id": "r", "status": "completed",
                "usage": { "input_tokens": 1, "output_tokens": 1, "total_tokens": 2 } } });
            Response::text(200, format!("data: {}\n\n", aiden_json::to_string(&done)))
                .with_header("content-type", "text/event-stream")
        });
        let desk = desk("https://chatgpt.com", &server);
        let refused = desk.runtime().resolve_runtime(OPENAI_CODEX_PROVIDER_ID, MODEL);
        assert!(refused.is_err(), "nothing is sent before signing in");

        desk.codex().service.commit_credential(&credential()).expect("stored");
        let events = desk.ask();
        assert!(matches!(events.last(), Some(AssistantMessageEvent::Done { .. })), "{events:?}");
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/backend-api/codex/responses");
        assert_eq!(requests[0].header("authorization"), Some(format!("Bearer {ACCESS}").as_str()));
        assert_eq!(requests[0].header("chatgpt-account-id"), Some("acct_1"));
    }

    #[test]
    fn a_rejected_sign_in_needs_attention_until_it_is_removed() {
        let server = FakeHttp::start(|_| Response::text(401, "{\"error\":{\"message\":\"expired\"}}"));
        let desk = desk("https://chatgpt.com", &server);
        desk.codex().service.commit_credential(&credential()).expect("stored");
        assert!(matches!(desk.next(), CodexUiEvent::StatusChanged { needs_attention: false }));
        assert_eq!(desk.codex().status(), Ok(CodexStatus { configured: true, needs_attention: false }));

        assert!(matches!(desk.ask().last(), Some(AssistantMessageEvent::Error { .. })));
        assert!(matches!(desk.next(), CodexUiEvent::StatusChanged { needs_attention: true }));
        assert_eq!(desk.codex().status(), Ok(CodexStatus { configured: true, needs_attention: true }));

        assert_eq!(desk.codex().logout(), Ok(()));
        assert_eq!(desk.codex().status(), Ok(CodexStatus::default()));
        assert!(desk.runtime().resolve_runtime(OPENAI_CODEX_PROVIDER_ID, MODEL).is_err());
    }

    /// Starts a sign-in and returns it with its first question, the method.
    fn started(desk: &Desk) -> (CodexAuthSession, CodexAuthPrompt) {
        let session = desk.codex().session(RandomIds.uuid()).expect("listens");
        session.start(Box::new(|result| assert_eq!(result, Ok(()))));
        match desk.next() {
            CodexUiEvent::Prompt(prompt) => (session, prompt),
            other => panic!("the method is asked first: {other:?}"),
        }
    }

    #[test]
    fn a_device_code_sign_in_stores_the_account() {
        let server = FakeHttp::start(|request| match request.path.as_str() {
            "/api/accounts/deviceauth/usercode" => {
                Response::json("{\"device_auth_id\":\"d\",\"user_code\":\"ABCD-EFGH\",\"interval\":\"1\"}")
            }
            "/api/accounts/deviceauth/token" => {
                Response::json("{\"authorization_code\":\"code\",\"code_verifier\":\"verifier\"}")
            }
            "/oauth/token" => Response::json(&format!(
                "{{\"access_token\":\"{ACCESS}\",\"refresh_token\":\"refresh-1\",\"expires_in\":3600}}"
            )),
            path => Response::text(404, path),
        });
        let desk = desk("https://auth.openai.com", &server);
        let (session, method) = started(&desk);
        let device_option = match &method.kind {
            aiden_providers::auth_flow::AuthPromptKind::Select(options) => options
                .iter()
                .find(|option| option.label.to_ascii_lowercase().contains("device"))
                .expect("device code option")
                .id
                .clone(),
            other => panic!("expected select prompt for method: {other:?}"),
        };
        session.respond(&method.prompt_id, &device_option, Box::new(|result| assert_eq!(result, Ok(()))));
        let mut device_notice = None;
        let cancelled = loop {
            match desk.next() {
                CodexUiEvent::Notice(CodexAuthEvent {
                    notice:
                        aiden_providers::codex_auth_view_state::CodexAuthNotice::DeviceCode {
                            user_code,
                            verification_uri,
                            expires_in_seconds,
                        },
                    ..
                }) => {
                    device_notice = Some((user_code, verification_uri, expires_in_seconds));
                }
                CodexUiEvent::Done { cancelled, .. } => break cancelled,
                CodexUiEvent::Failed { message, .. } => panic!("{message}"),
                _ => {}
            }
        };
        assert!(!cancelled);
        assert_eq!(
            device_notice,
            Some(("ABCD-EFGH".to_owned(), "https://auth.openai.com/codex/device".to_owned(), Some(900))),
            "the device code, verification URL, and 15-minute expiry are delivered"
        );
        assert_eq!(desk.codex().status(), Ok(CodexStatus { configured: true, needs_attention: false }));
    }

    #[test]
    fn one_sign_in_runs_at_a_time_and_quitting_ends_it() {
        let server = FakeHttp::start(|_| Response::text(500, ""));
        let desk = desk("https://auth.openai.com", &server);
        let (session, _) = started(&desk);
        let (send, answered) = std::sync::mpsc::channel();
        let second = desk.codex().session(RandomIds.uuid()).expect("listens");
        second.start(Box::new(move |result| {
            send.send(result.is_ok()).ok();
        }));
        assert_eq!(answered.recv_timeout(Duration::from_secs(20)), Ok(false));
        assert!(session.is_active());

        desk.codex().shutdown();
        assert_eq!(desk.codex().status(), Ok(CodexStatus::default()));
        assert!(server.requests().is_empty());
    }

    #[test]
    fn invalidating_the_document_cancels_an_active_sign_in_and_allows_a_new_one() {
        let server = FakeHttp::start(|_| Response::text(500, ""));
        let desk = desk("https://auth.openai.com", &server);
        let (session, method) = started(&desk);
        assert!(session.is_active());

        desk.codex().invalidate_document(Some("reopened-doc"));
        // Stale session can no longer respond under the rotated document id.
        let (send, answered) = std::sync::mpsc::channel();
        session.respond(
            &method.prompt_id,
            "device_code",
            Box::new(move |result| {
                send.send(result.is_ok()).ok();
            }),
        );
        assert_eq!(answered.recv_timeout(Duration::from_secs(20)), Ok(false));

        // The invalidated flow stops and frees the slot so a reopened window can start fresh.
        let mut started_again = false;
        for _ in 0..250 {
            let next = desk.codex().session(RandomIds.uuid()).expect("listens");
            let (tx, rx) = std::sync::mpsc::channel();
            next.start(Box::new(move |result| {
                tx.send(result.is_ok()).ok();
            }));
            if rx.recv_timeout(Duration::from_secs(5)) == Ok(true) {
                started_again = true;
                break;
            }
            std::thread::park_timeout(Duration::from_millis(20));
        }
        assert!(started_again, "a reopened document can start a new sign-in");
        assert_eq!(desk.codex().status(), Ok(CodexStatus::default()));
        assert!(server.requests().is_empty());
        desk.codex().shutdown();
    }
}
