//! `auth/oauth/anthropic.js`: Claude Pro/Max.

use aiden_json::Value;

use super::callback::{Arrived, CallbackOptions, CallbackWait};
use super::shared::{
    error_code, filled, json_body, json_or_null, ok, parse_authorization_input, pkce, positive, post, read_json,
    with_query,
};
use super::{ProviderOAuth, choose, oauth, progress, text};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthPrompt, AuthPromptKind};
use crate::pi_remote_catalog::{CancelToken, Credential};

const AUTHORIZE_URL: &str = "https://claude.ai/oauth/authorize";
const TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
/// Preferred so the port can be forwarded into containers or over SSH; Anthropic takes any
/// loopback port.
const CALLBACK_PORT: u16 = 53_692;
const CALLBACK_PATH: &str = "/callback";
const REDIRECT_URI: &str = "http://localhost:53692/callback";
const COPY_CODE_REDIRECT_URI: &str = "https://platform.claude.com/oauth/code/callback";
const SCOPES: &str =
    "org:create_api_key user:profile user:inference user:sessions:claude_code user:mcp_servers user:file_upload";
const EXPIRY_MARGIN_MS: i64 = 5 * 60 * 1_000;
const EXCHANGING: &str = "Exchanging authorization code for tokens...";

fn authorize_url(redirect_uri: &str, verifier: &str, challenge: &str) -> String {
    with_query(
        AUTHORIZE_URL,
        &[
            ("code", "true"),
            ("client_id", &aiden_pi_ai::auth::anthropic_client_id()),
            ("response_type", "code"),
            ("redirect_uri", redirect_uri),
            ("scope", SCOPES),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256"),
            ("state", verifier),
        ],
    )
}

/// The pasted code and its state, which must be this sign-in's when there is one.
fn pasted_code(input: &str, verifier: &str) -> Result<(String, String), AuthFailure> {
    let (code, state) = parse_authorization_input(input);
    let state = state.filter(|state| !state.is_empty()).unwrap_or_else(|| verifier.to_owned());
    if state != verifier {
        return Err(AuthFailure::new("OAuth state mismatch"));
    }
    Ok((code.unwrap_or_default(), state))
}

impl ProviderOAuth {
    pub(super) fn login_anthropic(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let methods = [("browser", "Browser login (default)"), ("copy_code", "Copy code login (headless)")];
        match choose(interaction, "Select Anthropic login method:", &methods)?.as_str() {
            "browser" => self.login_anthropic_browser(interaction),
            "copy_code" => self.login_anthropic_copy_code(interaction),
            method => Err(AuthFailure::new(format!("Unknown Anthropic login method: {method}"))),
        }
    }

    fn login_anthropic_browser(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let (verifier, challenge) = pkce();
        let listen = |port| {
            let options =
                CallbackOptions::new("Anthropic", CALLBACK_PATH).with_redirect_host("localhost").with_state(&verifier);
            CallbackWait::start(&self.callback_host, port, options)
        };
        // Without a callback server, login continues with the pasted redirect URL.
        let callback = listen(self.callback_port.unwrap_or(CALLBACK_PORT))
            .or_else(|_| listen(0))
            .unwrap_or_else(|_| CallbackWait::without_server());
        let redirect_uri = callback.redirect_uri().unwrap_or(REDIRECT_URI).to_owned();
        interaction.notify(AuthEvent::AuthUrl {
            url: authorize_url(&redirect_uri, &verifier, &challenge),
            instructions: Some(
                "Complete login in your browser. If the browser is on another machine, paste the final redirect URL here."
                    .to_owned(),
            ),
        })?;
        let prompt = AuthPrompt::new(
            AuthPromptKind::ManualCode,
            "Complete login in your browser, or paste the authorization code / redirect URL here:",
        )
        .with_placeholder(&redirect_uri);
        let (code, state) = match callback.wait(interaction, Some(prompt))? {
            Arrived::Callback(code) => (code.as_str().unwrap_or_default().to_owned(), verifier.clone()),
            Arrived::Pasted(input) => pasted_code(&input, &verifier)?,
        };
        self.exchange_anthropic(interaction, &code, &state, &verifier, &redirect_uri)
    }

    fn login_anthropic_copy_code(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let (verifier, challenge) = pkce();
        interaction.notify(AuthEvent::AuthUrl {
            url: authorize_url(COPY_CODE_REDIRECT_URI, &verifier, &challenge),
            instructions: Some(
                "Complete login in your browser, then copy the code Anthropic shows and paste it here.".to_owned(),
            ),
        })?;
        let prompt = AuthPrompt::new(AuthPromptKind::ManualCode, "Paste the code Anthropic shows after you sign in:")
            .with_placeholder("code#state");
        let (code, state) = pasted_code(&interaction.prompt(prompt)?, &verifier)?;
        self.exchange_anthropic(interaction, &code, &state, &verifier, COPY_CODE_REDIRECT_URI)
    }

    fn exchange_anthropic(
        &self,
        interaction: &AuthInteraction,
        code: &str,
        state: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<Credential, AuthFailure> {
        if code.is_empty() {
            return Err(AuthFailure::new("Missing authorization code"));
        }
        progress(interaction, EXCHANGING)?;
        let fields = [
            ("grant_type", "authorization_code"),
            ("client_id", &aiden_pi_ai::auth::anthropic_client_id()),
            ("code", code),
            ("state", state),
            ("redirect_uri", redirect_uri),
            ("code_verifier", verifier),
        ];
        self.anthropic_token("exchange", &fields, None, &interaction.signal())
    }

    /// `refreshAnthropicToken`.
    pub(super) fn refresh_anthropic(
        &self,
        credential: &Credential,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let refresh = text(credential, "refresh");
        let fields = [
            ("grant_type", "refresh_token"),
            ("client_id", &aiden_pi_ai::auth::anthropic_client_id()),
            ("refresh_token", refresh),
        ];
        self.anthropic_token("refresh", &fields, Some(refresh), signal)
    }

    fn anthropic_token(
        &self,
        operation: &str,
        fields: &[(&str, &str)],
        previous_refresh: Option<&str>,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let headers = [("content-type", "application/json"), ("accept", "application/json")];
        let response = self.send(post(TOKEN_URL, &headers, json_body(fields)), signal)?;
        if !ok(&response) {
            return Err(AuthFailure::new(format!(
                "Anthropic token {operation} failed with status {}{}",
                response.status,
                error_code(&json_or_null(&response))
            )));
        }
        let json = read_json(&response)
            .map_err(|_| AuthFailure::new(format!("Anthropic token {operation} returned invalid JSON")))?;
        // A refresh token that is not rotated may be left out; the current one stays valid.
        let refresh = filled(&json, "refresh_token").or_else(|| previous_refresh.map(str::to_owned));
        match (filled(&json, "access_token"), refresh, positive(&json, "expires_in")) {
            (Some(access), Some(refresh), Some(seconds)) => {
                Ok(Value::Object(oauth(&access, &refresh, self.expires_in(seconds, EXPIRY_MARGIN_MS))))
            }
            _ => Err(AuthFailure::new(format!("Anthropic token {operation} response is missing fields"))),
        }
    }
}
