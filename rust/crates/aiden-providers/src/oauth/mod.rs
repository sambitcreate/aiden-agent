//! Signing in to a provider's account: Pi's `auth/oauth/*.js` for every built-in but Codex
//! ([`crate::codex_oauth`]).
//!
//! The flows are the same in the window and in the terminal: each one talks to the person only
//! through an [`AuthInteraction`]. Endpoints are fixed; a test puts its own [`HttpFetch`] in
//! front. An error says which step failed, with the status and the server's short error code.
//! Pi quotes the whole answer, which can hold a token; these never do.

use std::sync::Arc;
use std::time::Duration;

use aiden_core::{Clock, EnvSnapshot, SystemClock};
use aiden_json::{Object, Value};

use crate::auth_flow::{AuthFailure, AuthInteraction, AuthOption, AuthPrompt, AuthPromptKind};
use crate::http::{FetchRequest, FetchResponse, HttpFetch, UreqFetch};
use crate::pi_remote_catalog::{CancelToken, Credential, OAuthAuth, PiError, credential_access};

mod anthropic;
pub(crate) mod callback;
pub(crate) mod device_code;
mod github_copilot;
mod kimi_coding;
mod meta;
mod openai_chatgpt;
mod openrouter;
mod radius;
mod radius_catalog;
pub(crate) mod shared;
mod xai;

pub use shared::Pause;

/// Names this installation to a provider that asks for it (`getProviderLoginDeviceId`).
pub type DeviceId = dyn Fn() -> Result<String, String> + Send + Sync;

/// Every provider's sign-in, with what it runs on.
#[derive(Clone)]
pub struct ProviderOAuth {
    /// Sends the requests.
    pub http: Arc<dyn HttpFetch>,
    /// Where the browser's redirect is received.
    pub callback_host: String,
    /// Tests only: listen here instead of on the port the provider knows.
    pub callback_port: Option<u16>,
    /// `Date.now()`.
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Waits between device-code checks and refresh attempts.
    pub pause: Arc<Pause>,
    /// What one refresh may take, retries included.
    pub refresh_limit: Duration,
    /// Asked only when a sign-in needs it.
    pub device_id: Arc<DeviceId>,
    kimi_host: String,
}

impl std::fmt::Debug for ProviderOAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderOAuth").field("callback_host", &self.callback_host).finish_non_exhaustive()
    }
}

/// `auth.oauth`'s name, `loginLabel ?? name`.
const PROVIDERS: [(&str, &str, &str); 8] = [
    ("anthropic", "Anthropic (Claude Pro/Max)", "Anthropic (Claude Pro/Max)"),
    ("github-copilot", "GitHub Copilot", "GitHub Copilot"),
    ("kimi-coding", "Kimi Code (subscription)", "Sign in with Kimi Code"),
    ("meta", "Meta (Muse subscription)", "Sign in with Meta"),
    ("openai", "OpenAI (ChatGPT subscription)", "Sign in with ChatGPT"),
    ("openrouter", "OpenRouter OAuth", "Sign in with OpenRouter"),
    ("radius", "Radius", "Radius"),
    ("xai", "xAI (Grok/X subscription)", "Sign in with SuperGrok or X Premium"),
];

/// The setup button of a provider's account sign-in (`loginLabel ?? name`).
pub fn login_label(provider_id: &str) -> Option<&'static str> {
    PROVIDERS.iter().find(|(id, _, _)| *id == provider_id).map(|(_, _, label)| *label)
}

/// Whether [`ProviderOAuth::login`] signs in to this provider.
pub fn offers_login(provider_id: &str) -> bool {
    login_label(provider_id).is_some()
}

impl ProviderOAuth {
    /// The app's own sign-ins. The environment moves the callback server
    /// (`PI_OAUTH_CALLBACK_HOST`) and Kimi's host (`KIMI_CODE_OAUTH_HOST`, `KIMI_OAUTH_HOST`) as
    /// it does in Pi.
    pub fn new(env: &EnvSnapshot, device_id: Arc<DeviceId>) -> Self {
        Self {
            http: Arc::new(UreqFetch),
            callback_host: shared::callback_host(env),
            callback_port: None,
            now_ms: Arc::new(|| SystemClock::new().now_ms()),
            pause: Arc::new(shared::pause),
            refresh_limit: shared::REFRESH_LIMIT,
            device_id,
            kimi_host: kimi_coding::host(env),
        }
    }

    /// `auth.oauth.login()`: signs in without storing anything.
    ///
    /// # Errors
    /// The person cancelled, the provider did not complete the sign-in, or it has none.
    pub fn login(&self, provider_id: &str, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        match provider_id {
            "anthropic" => self.login_anthropic(interaction),
            "github-copilot" => self.login_github_copilot(interaction),
            "kimi-coding" => self.login_kimi_coding(interaction),
            "meta" => self.login_meta(interaction),
            "openai" => self.login_openai_chatgpt(interaction),
            "openrouter" => self.login_openrouter(interaction),
            "radius" => self.login_radius(interaction),
            "xai" => self.login_xai(interaction),
            _ => Err(AuthFailure::new("This provider does not offer an account sign-in.")),
        }
    }

    /// `auth.oauth.refresh()`. It ends by itself after [`Self::refresh_limit`]; nobody can cancel
    /// it, since the provider may already have replaced the refresh token.
    ///
    /// # Errors
    /// The provider could not be reached or refused, or it has no account sign-in.
    pub fn refresh(&self, provider_id: &str, credential: &Credential) -> Result<Credential, PiError> {
        shared::within(self.refresh_limit, |signal| match provider_id {
            "anthropic" => self.refresh_anthropic(credential, signal),
            "github-copilot" => self.refresh_github_copilot(credential, signal),
            "kimi-coding" => self.refresh_kimi_coding(credential, signal),
            "meta" => self.mint_meta_key(text(credential, "refresh"), signal),
            "openai" => self.refresh_openai_chatgpt(credential, signal),
            "openrouter" => Ok(credential.clone()),
            "radius" => self.refresh_radius(credential, signal),
            "xai" => self.refresh_xai(credential, signal),
            _ => Err(AuthFailure::new("This provider does not offer an account sign-in.")),
        })
        .map_err(|failure| PiError::named(&failure.name, failure.message))
    }

    /// Pi's `auth.oauth` record: how a stored sign-in is refreshed and used. Signing in needs a
    /// person, so its `login` only says so.
    pub fn auth(&self, provider_id: &str) -> Option<OAuthAuth> {
        let (id, name, _) = PROVIDERS.iter().find(|(id, _, _)| *id == provider_id)?;
        let oauth = self.clone();
        Some(OAuthAuth {
            name: (*name).to_owned(),
            login: Arc::new(|| Err(PiError::new("Signing in needs an interactive window."))),
            refresh: Arc::new(move |credential| oauth.refresh(id, credential)),
            to_auth: Arc::new(|credential| Ok(request_auth(id, credential))),
        })
    }

    fn send(&self, request: FetchRequest, signal: &CancelToken) -> Result<FetchResponse, AuthFailure> {
        shared::send(&self.http, request, signal)
    }

    /// `Date.now() + seconds * 1000 - margin`.
    fn expires_in(&self, seconds: f64, margin_ms: i64) -> f64 {
        ((self.now_ms)() - margin_ms) as f64 + seconds * 1_000.0
    }
}

/// `auth.oauth.toAuth()`.
pub fn request_auth(provider_id: &str, credential: &Credential) -> Value {
    let access = credential_access(credential).unwrap_or_default();
    let mut auth = Object::new();
    if provider_id == "kimi-coding" {
        let mut headers = Object::new();
        headers.insert("Authorization", Value::from(format!("Bearer {access}")));
        auth.insert("headers", Value::Object(headers));
        return Value::Object(auth);
    }
    auth.insert("apiKey", Value::from(access));
    if provider_id == "github-copilot" {
        auth.insert("baseUrl", Value::from(github_copilot::credential_base_url(credential)));
    }
    Value::Object(auth)
}

fn text<'a>(credential: &'a Credential, name: &str) -> &'a str {
    credential.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn oauth(access: &str, refresh: &str, expires: f64) -> Object {
    let mut credential = Object::new();
    credential.insert("type", Value::from("oauth"));
    credential.insert("access", Value::from(access));
    credential.insert("refresh", Value::from(refresh));
    credential.insert("expires", Value::Number(expires));
    credential
}

pub(crate) fn choose(
    interaction: &AuthInteraction,
    message: &str,
    options: &[(&str, &str)],
) -> Result<String, AuthFailure> {
    let options = options
        .iter()
        .map(|(id, label)| AuthOption { id: (*id).to_owned(), label: (*label).to_owned(), description: None })
        .collect();
    interaction.prompt(AuthPrompt::new(AuthPromptKind::Select(options), message))
}

fn progress(interaction: &AuthInteraction, message: impl Into<String>) -> Result<(), AuthFailure> {
    interaction.notify(crate::auth_flow::AuthEvent::Progress { message: message.into() })
}
