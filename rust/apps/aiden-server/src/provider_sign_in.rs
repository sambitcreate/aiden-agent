//! `aiden auth login <provider>` with an account, or with a key where that takes several questions
//! (`packages/cli/src/auth.ts`), the model list it
//! fetches then, and the refresh of the sign-in it stored. The sign-ins themselves are the desktop app's: [`aiden_providers::oauth`] and
//! [`aiden_providers::codex_oauth`].

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use aiden_core::{EnvSnapshot, IdSource as _, RandomIds};
use aiden_json::Value;
use aiden_providers::api_key_login;
use aiden_providers::auth_flow::{
    AuthBackend, AuthFailure, AuthFlowDependencies, AuthInteraction, AuthPromptKind, AuthType, LogoutBackend,
};
use aiden_providers::codex_auth_session::{CodexAuthDone, CodexAuthError, CodexAuthSession, CodexAuthSessionHandlers};
use aiden_providers::codex_auth_view_state::{CodexAuthEvent, CodexAuthNotice, CodexAuthPrompt};
use aiden_providers::codex_oauth::CodexOAuth;
use aiden_providers::http::{FetchError, FetchRequest, FetchResponse, HttpFetch};
use aiden_providers::oauth::{ProviderOAuth, offers_login};
use aiden_providers::pi_remote_catalog::Credential;
use aiden_providers::provider_list::{OPENAI_CODEX_PROVIDER_ID, registered_builtin_provider};
use aiden_providers::sign_ins::SignIns;

use crate::daemon_turns::refresh_after_sign_in;
use crate::serve_lifetime::{atomic_json, read_json};
use crate::serve_parity::credentials::CliProviderCredentials;

/// Whether `aiden auth login <provider> oauth` signs in to this provider.
pub fn offers_account_login(provider_id: &str) -> bool {
    provider_id == OPENAI_CODEX_PROVIDER_ID || offers_login(provider_id)
}

/// Every account sign-in, as the server uses it.
#[derive(Clone)]
pub struct ServerSignIns {
    /// ChatGPT / Codex.
    pub codex: CodexOAuth,
    /// Every other provider.
    pub others: ProviderOAuth,
    agent_dir: PathBuf,
    env: EnvSnapshot,
}

impl std::fmt::Debug for ServerSignIns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerSignIns").finish_non_exhaustive()
    }
}

impl ServerSignIns {
    /// The sign-ins of the server whose files are in `agent_dir`.
    pub fn new(agent_dir: &Path, env: &EnvSnapshot) -> Self {
        let settings = agent_dir.join("settings.json");
        let device_id = Arc::new(move || device_id(&settings));
        let (codex, others) = (CodexOAuth::new(env), ProviderOAuth::new(env, device_id));
        Self { codex, others, agent_dir: agent_dir.to_owned(), env: env.clone() }
    }

    fn login(&self, provider_id: &str, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        if provider_id == OPENAI_CODEX_PROVIDER_ID {
            self.codex.login(interaction)
        } else {
            self.others.login(provider_id, interaction)
        }
    }

    /// Refreshes a stored sign-in. A credential's own `tokenUrl`, or the environment's for Anthropic
    /// and OpenAI, replaces the provider's token endpoint.
    ///
    /// # Errors
    /// The provider could not be reached or refused. Never what it answered.
    pub fn refresh(&self, provider_id: &str, credential: &Credential, env: &EnvSnapshot) -> Result<Credential, String> {
        let own = credential.get("tokenUrl").and_then(Value::as_str).filter(|url| !url.trim().is_empty());
        let variable = match provider_id {
            "anthropic" => env.non_empty("AIDEN_ANTHROPIC_OAUTH_TOKEN_URL"),
            "openai" | OPENAI_CODEX_PROVIDER_ID => env.non_empty("AIDEN_OPENAI_OAUTH_TOKEN_URL"),
            _ => None,
        };
        let mut sign_ins = self.clone();
        if let Some(url) = own.or(variable) {
            sign_ins.codex.endpoints.token = url.to_owned();
            sign_ins.others.http = Arc::new(TokenEndpoint { url: url.to_owned(), http: self.others.http.clone() });
        }
        let refreshed = if provider_id == OPENAI_CODEX_PROVIDER_ID {
            sign_ins.codex.refresh(credential)
        } else {
            sign_ins.others.refresh(provider_id, credential)
        };
        let mut refreshed = refreshed.map_err(|error| error.message)?;
        if let (Some(url), Some(object)) = (own, refreshed.as_object_mut()) {
            object.insert("tokenUrl", Value::from(url));
        }
        Ok(refreshed)
    }
}

/// Sends every request to one address.
struct TokenEndpoint {
    url: String,
    http: Arc<dyn HttpFetch>,
}

impl HttpFetch for TokenEndpoint {
    fn fetch(&self, request: &FetchRequest) -> Result<FetchResponse, FetchError> {
        let mut request = request.clone();
        request.url.clone_from(&self.url);
        self.http.fetch(&request)
    }
}

/// `settings.getOrCreateDeviceId()`.
fn device_id(settings: &Path) -> Result<String, String> {
    let mut document = read_json::<serde_json::Value>(settings)?.unwrap_or_else(|| serde_json::json!({}));
    if let Some(existing) = document.get("deviceId").and_then(serde_json::Value::as_str).filter(|id| !id.is_empty()) {
        return Ok(existing.to_owned());
    }
    let created = RandomIds.uuid();
    if let Some(object) = document.as_object_mut() {
        object.insert("deviceId".to_owned(), serde_json::Value::String(created.clone()));
        atomic_json(settings, &document)?;
    }
    Ok(created)
}

/// Where the person signs in.
pub trait SignInTerminal: Send + Sync {
    /// Shows a line.
    fn show(&self, line: &str);
    /// Asks for one line. A `hidden` answer is not shown while it is typed.
    ///
    /// # Errors
    /// Nothing can be read any more.
    fn ask(&self, question: &str, hidden: bool) -> Result<String, String>;
}

struct Backend {
    provider_id: String,
    auth_type: AuthType,
    sign_ins: ServerSignIns,
    store: CliProviderCredentials,
    runtime: tokio::runtime::Handle,
}

impl LogoutBackend for Backend {
    fn snapshot(&self) -> Result<Value, AuthFailure> {
        Ok(Value::Null)
    }
    fn logout(&self) -> Result<(), AuthFailure> {
        self.runtime.block_on(self.store.delete(&self.provider_id)).map(|_| ()).map_err(AuthFailure::new)
    }
}

impl AuthBackend for Backend {
    fn authenticate(&self, interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
        match self.auth_type {
            AuthType::OAuth => self.sign_ins.login(&self.provider_id, interaction),
            AuthType::ApiKey => {
                let name = registered_builtin_provider(&self.provider_id).and_then(|provider| provider.api_key_name);
                api_key_login::login(&self.provider_id, name.unwrap_or("API key"), interaction)
            }
        }
    }
    fn commit_credential(&self, credential: Value) -> Result<Option<String>, AuthFailure> {
        let expected = if self.auth_type == AuthType::OAuth { "oauth" } else { "api_key" };
        if credential.get("type").and_then(Value::as_str) != Some(expected) {
            return Err(AuthFailure::new("The provider returned a different credential type."));
        }
        let credential = serde_json::from_str(&aiden_json::to_string(&credential))
            .map_err(|_| AuthFailure::new("The provider returned an unreadable credential."))?;
        self.runtime
            .block_on(self.store.modify(&self.provider_id, move |_| Ok(Some(credential))))
            .map_err(AuthFailure::new)?;
        let ServerSignIns { agent_dir, env, others, .. } = &self.sign_ins;
        Ok(refresh_after_sign_in(agent_dir, env, Arc::clone(&others.http), &self.provider_id))
    }
}

enum Step {
    Prompt(CodexAuthPrompt),
    Event(CodexAuthEvent),
    Done(CodexAuthDone),
    Failed(String),
}

struct Steps(Sender<Step>);

impl CodexAuthSessionHandlers for Steps {
    fn on_prompt(&self, prompt: CodexAuthPrompt) {
        self.0.send(Step::Prompt(prompt)).ok();
    }
    fn on_event(&self, event: CodexAuthEvent) {
        self.0.send(Step::Event(event)).ok();
    }
    fn on_done(&self, done: CodexAuthDone) {
        self.0.send(Step::Done(done)).ok();
    }
    fn on_error(&self, error: CodexAuthError) {
        self.0.send(Step::Failed(error.message)).ok();
    }
}

/// Signs in to `provider_id`, with its account or with a key, and stores the credential. Blocks until the person is done, so it runs
/// on a thread of its own; `runtime` only does the store's work.
///
/// # Errors
/// The provider has no such sign-in, or did not complete it.
pub fn interactive_login(
    provider_id: &str,
    auth_type: AuthType,
    sign_ins: ServerSignIns,
    store: CliProviderCredentials,
    runtime: tokio::runtime::Handle,
    terminal: Arc<dyn SignInTerminal>,
) -> Result<serde_json::Value, String> {
    let pages = Arc::clone(&terminal);
    let flow = SignIns::new(AuthFlowDependencies::new(
        move |id, _| {
            Ok(Arc::new(Backend {
                provider_id: id.to_owned(),
                auth_type,
                sign_ins: sign_ins.clone(),
                store: store.clone(),
                runtime: runtime.clone(),
            }) as Arc<dyn AuthBackend>)
        },
        move |url| {
            pages.show(url);
            Ok(())
        },
    ));
    let (send, steps) = channel();
    let session = flow.session(provider_id, auth_type, RandomIds.uuid(), Arc::new(Steps(send.clone())))?;
    session.start(Box::new(move |started| {
        if let Err(message) = started {
            send.send(Step::Failed(message)).ok();
        }
    }));
    let done = follow(&session, &steps, &terminal);
    flow.shutdown();
    let done = done?;
    let mut answer = serde_json::json!({ "provider": provider_id, "signedIn": !done.cancelled });
    if let (Some(warning), Some(object)) = (done.warning, answer.as_object_mut()) {
        object.insert("warning".to_owned(), serde_json::Value::String(warning));
    }
    Ok(answer)
}

fn follow(
    session: &CodexAuthSession,
    steps: &Receiver<Step>,
    terminal: &Arc<dyn SignInTerminal>,
) -> Result<CodexAuthDone, String> {
    loop {
        match steps.recv().map_err(|_| "The sign-in ended unexpectedly.".to_owned())? {
            Step::Prompt(prompt) => {
                // The browser may finish the sign-in while the terminal still waits for a line.
                let (session, terminal) = (session.clone(), Arc::clone(terminal));
                std::thread::spawn(move || ask(&session, &prompt, terminal.as_ref()));
            }
            Step::Event(event) => match event.notice {
                CodexAuthNotice::DeviceCode { user_code, .. } => terminal.show(&format!("Code: {user_code}")),
                CodexAuthNotice::AuthUrl { instructions, .. } => {
                    if let Some(instructions) = instructions {
                        terminal.show(&instructions);
                    }
                }
                CodexAuthNotice::Status { message } | CodexAuthNotice::BrowserOpenFailed { message, .. } => {
                    terminal.show(&message);
                }
            },
            Step::Done(done) => return Ok(done),
            Step::Failed(message) => return Err(message),
        }
    }
}

/// Asks one question. An answer that is refused or cannot be read ends the sign-in.
fn ask(session: &CodexAuthSession, prompt: &CodexAuthPrompt, terminal: &dyn SignInTerminal) {
    if let AuthPromptKind::Select(options) = &prompt.kind {
        for option in options {
            terminal.show(&format!("{}: {}", option.id, option.label));
        }
    }
    let hidden = prompt.kind == AuthPromptKind::Secret;
    let cancel = {
        let session = session.clone();
        move || session.cancel(Box::new(|_| {}))
    };
    match terminal.ask(&prompt.message, hidden) {
        Ok(answer) => session.respond(
            &prompt.prompt_id,
            answer.trim(),
            Box::new(move |answered| {
                if answered.is_err() {
                    cancel();
                }
            }),
        ),
        Err(_) => cancel(),
    }
}
