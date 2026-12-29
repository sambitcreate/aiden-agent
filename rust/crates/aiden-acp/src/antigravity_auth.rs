//! Google sign-in for Antigravity (`main/services/antigravity/auth.ts`).
//!
//! Antigravity never opens a browser itself: its `BROWSER` hook prints the authorization URL,
//! Aiden validates it and hands it to its own sign-in UI (which opens the URL only on explicit
//! button press), and Google redirects to Antigravity's loopback listener. If that redirect
//! page cannot load, the user may paste the final URL, which is validated against the pending
//! sign-in and forwarded once to the listener.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::antigravity::{
    ANTIGRAVITY_SIGN_IN_METHOD, antigravity_settings_path, antigravity_token_path, authorization_url_from_stderr,
};
use crate::connection::{AcpClientCapabilityOptions, AcpConnection};
use crate::errors::{AcpHarnessError, AcpHarnessErrorCode, abort_error, is_abort_error};
use crate::launcher::AcpLaunchedProcess;

const SIGN_IN_TIMEOUT_MS: u64 = 10 * 60_000;
const CALLBACK_TIMEOUT_SECS: u64 = 10;

/// Validated Google OAuth authorization request printed by Antigravity's `BROWSER` hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAuthorization {
    pub url: Url,
    pub state: String,
    pub port: u16,
}

/// Accept only Google's OAuth endpoint redirecting to a local loopback listener (`parseAuthorizationUrl`).
pub fn parse_authorization_url(raw: &str) -> Option<PendingAuthorization> {
    let url = Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https" || url.host_str() != Some("accounts.google.com") || url.path() != "/o/oauth2/v2/auth" {
        return None;
    }
    let states: Vec<String> = url.query_pairs().filter(|(k, _)| k == "state").map(|(_, v)| v.into_owned()).collect();
    if states.len() != 1 || states[0].is_empty() {
        return None;
    }
    let response_type = url.query_pairs().find(|(k, _)| k == "response_type").map(|(_, v)| v.into_owned());
    if response_type.as_deref() != Some("code") {
        return None;
    }
    let redirect_raw = url.query_pairs().find(|(k, _)| k == "redirect_uri").map(|(_, v)| v.into_owned())?;
    let redirect = Url::parse(&redirect_raw).ok()?;
    let port = redirect.port()?;
    if redirect.scheme() != "http" || redirect.host_str() != Some("127.0.0.1") || port < 1024 {
        return None;
    }
    Some(PendingAuthorization { url, state: states[0].clone(), port })
}

/// Validate a pasted redirect URL against the pending sign-in. Returns the exact URL to forward
/// (`parseCallbackUrl`).
pub fn parse_callback_url(raw: &str, pending: &PendingAuthorization) -> Result<Url, AcpHarnessError> {
    let url = Url::parse(raw.trim()).map_err(|_| {
        AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "Paste the complete address from the page Google redirected you to.",
        )
    })?;
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.port() != Some(pending.port) {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "This address does not belong to the current sign-in.",
        ));
    }
    let states: Vec<String> = url.query_pairs().filter(|(k, _)| k == "state").map(|(_, v)| v.into_owned()).collect();
    if states.len() != 1 || states[0] != pending.state {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "This address does not belong to the current sign-in.",
        ));
    }
    let codes = url.query_pairs().filter(|(k, _)| k == "code").count();
    let errors = url.query_pairs().filter(|(k, _)| k == "error").count();
    if codes + errors != 1 {
        return Err(AcpHarnessError::new(
            AcpHarnessErrorCode::InvalidInput,
            "This address is not a Google sign-in response.",
        ));
    }
    Ok(url)
}

async fn forward_callback(url: Url) -> Result<(), AcpHarnessError> {
    let port = url.port().ok_or_else(|| {
        AcpHarnessError::new(AcpHarnessErrorCode::InvalidInput, "This address does not belong to the current sign-in.")
    })?;
    let path_and_query = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    };
    let target = format!("http://127.0.0.1:{port}{path_and_query}");
    let res = tokio::time::timeout(
        Duration::from_secs(CALLBACK_TIMEOUT_SECS),
        tokio::task::spawn_blocking(move || {
            let config = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(CALLBACK_TIMEOUT_SECS)))
                .http_status_as_error(false)
                .build();
            let agent = ureq::Agent::new_with_config(config);
            agent.get(&target).call().map(|mut resp| {
                drop(resp.body_mut().read_to_string());
            })
        }),
    )
    .await;
    match res {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(Ok(Err(err))) => Err(AcpHarnessError::new(AcpHarnessErrorCode::Auth, err.to_string())),
        Ok(Err(err)) => Err(AcpHarnessError::new(AcpHarnessErrorCode::Auth, err.to_string())),
        Err(_) => Err(AcpHarnessError::new(
            AcpHarnessErrorCode::Timeout,
            "The sign-in response timed out. Start sign-in again.",
        )),
    }
}

/// Turn agent failures into specific, actionable copy (`signInFailureMessage`).
pub fn sign_in_failure_message(error: &AcpHarnessError) -> String {
    sign_in_failure_message_parts(&error.message, error.rpc_code, Some(error.code))
}

/// Text/code form of [`sign_in_failure_message`] for arbitrary error messages.
pub fn sign_in_failure_message_parts(
    text: &str,
    rpc_code: Option<i64>,
    harness_code: Option<AcpHarnessErrorCode>,
) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("subscription_required") {
        return "This Google account needs an eligible Antigravity subscription.".to_owned();
    }
    if lower.contains("access_denied") {
        return "Google sign-in was not approved. Start sign-in again.".to_owned();
    }
    if rpc_code == Some(-32603) {
        return "Antigravity signed in but could not start a session. Try again in a moment.".to_owned();
    }
    if matches!(
        harness_code,
        Some(AcpHarnessErrorCode::Install | AcpHarnessErrorCode::Timeout | AcpHarnessErrorCode::ProcessExit)
    ) {
        return text.to_owned();
    }
    "Google sign-in did not finish. Start sign-in again.".to_owned()
}

/// Whether `state_dir` has a saved Antigravity refresh token (`hasAntigravitySignIn`).
pub fn has_antigravity_sign_in(state_dir: &Path) -> bool {
    let Ok(raw) = std::fs::read_to_string(antigravity_token_path(state_dir)) else {
        return false;
    };
    let Ok(val) = aiden_json::parse(&raw) else {
        return false;
    };
    val.get("refresh_token").and_then(aiden_json::Value::as_str).is_some_and(|token| !token.is_empty())
}

/// Remove local Antigravity token and auth settings (`clearAntigravityCredentials`).
pub fn clear_antigravity_credentials(state_dir: &Path) {
    drop(std::fs::remove_file(antigravity_token_path(state_dir)));
    drop(std::fs::remove_file(antigravity_settings_path(state_dir)));
}

/// Auth notification emitted to the sign-in UI (`AuthEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AntigravityAuthEvent {
    Progress { message: String },
    AuthUrl { url: String, instructions: String },
    Info { message: String },
}

/// Auth prompt shown to the user (`AuthPrompt` — manual callback redirect fallback).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityAuthPrompt {
    pub kind: String,
    pub message: String,
    pub placeholder: String,
}

/// Interactive UI channel for Google sign-in (`AuthInteraction`).
#[async_trait]
pub trait AntigravityAuthInteraction: Send + Sync {
    fn signal(&self) -> CancellationToken;
    fn notify(&self, event: AntigravityAuthEvent);
    async fn prompt(&self, prompt: AntigravityAuthPrompt, cancel: CancellationToken) -> Result<String, String>;
}

pub type AuthLaunchFn = Arc<
    dyn Fn(
            Arc<dyn Fn(&str) + Send + Sync>,
        ) -> Pin<Box<dyn Future<Output = Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError>> + Send>>
        + Send
        + Sync,
>;

/// Run interactive Google sign-in through the Antigravity ACP agent (`signInWithGoogle`).
pub async fn sign_in_with_google(
    interaction: Arc<dyn AntigravityAuthInteraction>,
    cwd: &str,
    launch: AuthLaunchFn,
) -> Result<(), AcpHarnessError> {
    let signal = interaction.signal();
    if signal.is_cancelled() {
        return Err(abort_error(Some("Sign-in was cancelled.")));
    }

    let (announce_tx, announce_rx) = oneshot::channel::<PendingAuthorization>();
    let announce_slot = Arc::new(Mutex::new(Some(announce_tx)));
    let on_stderr: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| {
        let Some(raw) = authorization_url_from_stderr(line) else { return };
        let Some(parsed) = parse_authorization_url(&raw) else { return };
        if let Some(tx) = announce_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
            drop(tx.send(parsed));
        }
    });

    let launched = launch(on_stderr).await?;
    let connection = AcpConnection::new(Arc::clone(launched.process()), None, AcpClientCapabilityOptions::default());
    let prompt_cancel = signal.child_token();

    let result: Result<(), AcpHarnessError> = async {
        interaction.notify(AntigravityAuthEvent::Progress { message: "Starting Google sign-in…".to_owned() });
        connection.initialize(Some(&signal)).await?;

        // Spawn observer for the authorization URL printed on stderr -> notify UI + manual redirect fallback.
        let ui_interaction = Arc::clone(&interaction);
        let fallback_cancel = prompt_cancel.clone();
        tokio::spawn(async move {
            let Ok(authorization) = announce_rx.await else { return };
            if fallback_cancel.is_cancelled() {
                return;
            }
            ui_interaction.notify(AntigravityAuthEvent::AuthUrl {
                url: authorization.url.to_string(),
                instructions: "Finish signing in to Google in your browser.".to_owned(),
            });
            // Fallback for when the browser cannot reach the local redirect page.
            while !fallback_cancel.is_cancelled() {
                let pasted = match ui_interaction
                    .prompt(
                        AntigravityAuthPrompt {
                            kind: "manual_code".to_owned(),
                            message: "If the final page does not load, paste its full address here.".to_owned(),
                            placeholder: "http://127.0.0.1:…/?state=…&code=…".to_owned(),
                        },
                        fallback_cancel.clone(),
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(_) => return,
                };
                match parse_callback_url(&pasted, &authorization) {
                    Ok(valid_url) => match forward_callback(valid_url).await {
                        Ok(()) => return,
                        Err(err) => {
                            ui_interaction.notify(AntigravityAuthEvent::Info { message: err.message });
                        }
                    },
                    Err(err) => {
                        ui_interaction.notify(AntigravityAuthEvent::Info { message: err.message });
                    }
                }
            }
        });

        connection.authenticate(ANTIGRAVITY_SIGN_IN_METHOD, Some(&signal), Some(SIGN_IN_TIMEOUT_MS)).await?;
        interaction.notify(AntigravityAuthEvent::Progress { message: "Checking Antigravity access…".to_owned() });
        connection.new_session(cwd, &[], Some(&signal)).await?;
        Ok(())
    }
    .await;

    prompt_cancel.cancel();
    launched.dispose().await;

    match result {
        Ok(()) => Ok(()),
        Err(err) => {
            if is_abort_error(&err) || signal.is_cancelled() {
                Err(err)
            } else {
                Err(AcpHarnessError::new(AcpHarnessErrorCode::Auth, sign_in_failure_message(&err)))
            }
        }
    }
}

pub type SignOutLaunchFn = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = Result<Arc<dyn AcpLaunchedProcess>, AcpHarnessError>> + Send>>
        + Send
        + Sync,
>;

/// Sign out through the agent when possible, then remove local credentials regardless (`signOutOfGoogle`).
pub async fn sign_out_of_google(state_dir: &Path, launch: Option<SignOutLaunchFn>) {
    if let Some(launch) = launch
        && has_antigravity_sign_in(state_dir)
        && let Ok(launched) = launch().await
    {
        let connection =
            AcpConnection::new(Arc::clone(launched.process()), None, AcpClientCapabilityOptions::default());
        if let Ok(init) = connection.initialize(None).await
            && init.agent_capabilities.as_ref().and_then(|c| c.auth.as_ref()).and_then(|a| a.logout.as_ref()).is_some()
        {
            drop(connection.logout(None).await);
        }
        launched.dispose().await;
    }
    clear_antigravity_credentials(state_dir);
}
