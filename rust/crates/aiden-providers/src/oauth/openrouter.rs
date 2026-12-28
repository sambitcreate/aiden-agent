//! `auth/oauth/openrouter.js`: OpenRouter hands out a lasting API key instead of a token pair.

use std::time::Duration;

use aiden_core::{IdSource, RandomIds};
use aiden_json::Value;

use super::callback::{Arrived, CallbackError, CallbackOptions, CallbackWait};
use super::shared::{
    error_code, filled, json_body, json_or_null, ok, parse_authorization_input, pkce, post, with_query,
};
use super::{ProviderOAuth, oauth, progress};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthPrompt, AuthPromptKind};
use crate::pi_remote_catalog::{CancelToken, Credential};

const AUTHORIZE_URL: &str = "https://openrouter.ai/auth";
const TOKEN_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// `Number.MAX_SAFE_INTEGER`: the key does not expire.
const NEVER: f64 = 9_007_199_254_740_991.0;

impl ProviderOAuth {
    pub(super) fn login_openrouter(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let (verifier, challenge) = pkce();
        // OpenRouter sends no `state`; the random path keeps stray requests from completing the
        // sign-in.
        let path = format!("/oauth/callback/{}", RandomIds.uuid());
        let (oauth, signal, secret) = (self.clone(), interaction.signal(), verifier.clone());
        let options =
            CallbackOptions::new("OpenRouter", &path).with_timeout(LOGIN_TIMEOUT).with_complete(move |code, _| {
                oauth.exchange_openrouter(&code, &secret, &signal).map_err(CallbackError::Failed)
            });
        let callback = CallbackWait::start(&self.callback_host, 0, options)
            .map_err(|_| AuthFailure::new("The sign-in callback server could not start."))?;
        let redirect_uri = callback.redirect_uri().unwrap_or_default().to_owned();
        progress(interaction, format!("Listening for OpenRouter OAuth callback on {redirect_uri}"))?;
        interaction.notify(AuthEvent::AuthUrl {
            url: with_query(
                AUTHORIZE_URL,
                &[
                    ("callback_url", &redirect_uri),
                    ("code_challenge", &challenge),
                    ("code_challenge_method", "S256"),
                ],
            ),
            instructions: Some(
                "Complete sign-in in your browser. If the browser is on another machine, paste the final redirect URL here."
                    .to_owned(),
            ),
        })?;
        let prompt = AuthPrompt::new(
            AuthPromptKind::ManualCode,
            "Complete sign-in in your browser, or paste the authorization code / redirect URL here:",
        )
        .with_placeholder(&redirect_uri);
        match callback.wait(interaction, Some(prompt))? {
            Arrived::Callback(credential) => Ok(credential),
            Arrived::Pasted(input) => {
                let code = parse_authorization_input(&input).0.filter(|code| !code.is_empty());
                let code = code.ok_or_else(|| AuthFailure::new("Missing authorization code"))?;
                progress(interaction, "Exchanging authorization code for an API key...")?;
                self.exchange_openrouter(&code, &verifier, &interaction.signal())
            }
        }
    }

    fn exchange_openrouter(&self, code: &str, verifier: &str, signal: &CancelToken) -> Result<Credential, AuthFailure> {
        let headers = [("accept", "application/json"), ("content-type", "application/json")];
        let body = json_body(&[("code", code), ("code_verifier", verifier), ("code_challenge_method", "S256")]);
        let response = self.send(post(TOKEN_URL, &headers, body), signal)?;
        let json = json_or_null(&response);
        if !ok(&response) {
            return Err(AuthFailure::new(format!(
                "OpenRouter OAuth key exchange failed (HTTP {}){}",
                response.status,
                error_code(&json)
            )));
        }
        let key = filled(&json, "key");
        let key = key.ok_or_else(|| AuthFailure::new("OpenRouter OAuth response carries no \"key\""))?;
        Ok(Value::Object(oauth(&key, "", NEVER)))
    }
}
