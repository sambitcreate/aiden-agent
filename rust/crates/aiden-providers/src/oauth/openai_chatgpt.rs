//! `auth/oauth/openai-chatgpt.js`: a ChatGPT subscription for the OpenAI provider. Every sign-in
//! registers a client of its own; OpenAI returns its id with the redirect.
//!
//! Pi ends the sign-in on an error redirect even without this sign-in's state; here one without it
//! is refused like every other, so another page cannot end a sign-in.

use std::io::ErrorKind;

use aiden_json::{Object, Value};

use super::callback::{Arrived, CallbackError, CallbackOptions, CallbackWait};
use super::shared::{
    base64_url, error_code, filled, first, form_for_json, json_or_null, ok, pkce, positive, random_bytes, with_query,
};
use super::{ProviderOAuth, oauth, progress, text};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthPrompt, AuthPromptKind};
use crate::pi_remote_catalog::{CancelToken, Credential};

const DYNAMIC_CLIENT_ID: &str = "dynamic_agent_client";
const AGENT_NAME_HINT: &str = "Aiden Agent";
const AUTHORIZE_URL: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN_URL: &str = "https://auth.openai.com/api/accounts/oauth/token";
const RESOURCE: &str = "https://api.openai.com/v1";
const CALLBACK_PORT: u16 = 1455;
const CALLBACK_PATH: &str = "/auth/callback";
const REDIRECT_URI: &str = "http://127.0.0.1:1455/auth/callback";
const DIRECT_TOKEN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPE: &str = "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// Refresh this long before the real expiry so a request never starts with a dying token.
const EXPIRY_MARGIN_MS: i64 = 3 * 60 * 1_000;
const NO_CLIENT_ID: &str = "OpenAI OAuth registration callback did not contain an issued client ID";

/// `agentHostId`: OpenAI names an installation by a stable URI.
fn agent_host_id(device_id: &str) -> Result<String, AuthFailure> {
    let is_uuid = device_id.len() == 36
        && device_id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    if !is_uuid {
        return Err(AuthFailure::new("Sign in with ChatGPT requires a device ID (UUID) for this installation"));
    }
    Ok(format!("urn:uuid:{}", device_id.to_ascii_lowercase()))
}

fn issued_client(query: &str) -> Option<String> {
    first(query, "client_id").map(|id| id.trim().to_owned()).filter(|id| !id.is_empty())
}

/// `authorizationResultFromManualInput`: the code and issued client of the pasted callback URL.
fn pasted_callback(input: &str, state: &str) -> Result<(String, String), AuthFailure> {
    let url =
        url::Url::parse(input.trim()).map_err(|_| AuthFailure::new("Paste the full callback URL from the browser"))?;
    let (base, _) = url.as_str().split_once('?').unwrap_or((url.as_str(), ""));
    if base != REDIRECT_URI {
        return Err(AuthFailure::new(format!("The pasted callback URL must start with {REDIRECT_URI}")));
    }
    let query = url.query().unwrap_or_default();
    if first(query, "error").is_some_and(|error| !error.is_empty()) {
        return Err(AuthFailure::new("ChatGPT authorization failed"));
    }
    let code = first(query, "code").filter(|code| !code.is_empty());
    let code = code.ok_or_else(|| AuthFailure::new("Missing authorization code"))?;
    if first(query, "state").as_deref() != Some(state) {
        return Err(AuthFailure::new("OAuth state mismatch"));
    }
    Ok((code, issued_client(query).ok_or_else(|| AuthFailure::new(NO_CLIENT_ID))?))
}

impl ProviderOAuth {
    pub(super) fn login_openai_chatgpt(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let host_id = agent_host_id(&(self.device_id)().map_err(AuthFailure::new)?)?;
        let (verifier, challenge) = pkce();
        let (state, nonce) = (base64_url(&random_bytes()), base64_url(&random_bytes()));
        let options = CallbackOptions::new("ChatGPT", CALLBACK_PATH).with_state(&state).with_complete(|code, query| {
            let client = issued_client(query).ok_or(CallbackError::Refused(NO_CLIENT_ID))?;
            let mut result = Object::new();
            result.insert("code", Value::from(code));
            result.insert("clientId", Value::from(client));
            Ok(Value::Object(result))
        });
        // Without this server, the redirect would reach whatever else holds the port (another
        // sign-in or the Codex CLI), which refuses it.
        let callback = CallbackWait::start(&self.callback_host, self.callback_port.unwrap_or(CALLBACK_PORT), options)
            .map_err(|error| {
                if error.kind() == ErrorKind::AddrInUse {
                    AuthFailure::new("Port 1455 is in use, probably by an unfinished sign-in or by the Codex CLI. Cancel that sign-in and try again.")
                        .with_code("EADDRINUSE")
                } else {
                    AuthFailure::new("The sign-in callback server could not start.")
                }
            })?;
        let url = with_query(
            AUTHORIZE_URL,
            &[
                ("client_id", DYNAMIC_CLIENT_ID),
                ("agent_name_hint", AGENT_NAME_HINT),
                ("ext_agent_host_id", &host_id),
                ("response_type", "code"),
                ("redirect_uri", REDIRECT_URI),
                ("resource", RESOURCE),
                ("scope", SCOPE),
                ("state", &state),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
                ("nonce", &nonce),
            ],
        );
        interaction.notify(AuthEvent::AuthUrl {
            url,
            instructions: Some(
                "Complete sign-in in your browser. If the callback does not complete, paste the final redirect URL here."
                    .to_owned(),
            ),
        })?;
        let prompt = AuthPrompt::new(
            AuthPromptKind::ManualCode,
            "Complete login in your browser, or paste the final redirect URL here:",
        )
        .with_placeholder(REDIRECT_URI);
        let (code, client) = match callback.wait(interaction, Some(prompt))? {
            Arrived::Callback(result) => (text(&result, "code").to_owned(), text(&result, "clientId").to_owned()),
            Arrived::Pasted(input) => pasted_callback(&input, &state)?,
        };
        progress(interaction, "Exchanging authorization code for tokens...")?;
        let fields = [
            ("grant_type", "authorization_code"),
            ("client_id", client.as_str()),
            ("code", code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("resource", RESOURCE),
        ];
        let token = self.openai_token(&fields, &interaction.signal())?;
        // The ID token is not used to identify the person; its presence is part of the contract.
        if filled(&token, "id_token").is_none() {
            return Err(AuthFailure::new("OpenAI OAuth token response did not contain an ID token"));
        }
        self.openai_credential(&token, &client)
    }

    pub(super) fn refresh_openai_chatgpt(
        &self,
        credential: &Credential,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let client = text(credential, "clientId");
        if client.trim().is_empty() {
            return Err(AuthFailure::new(
                "Stored OpenAI OAuth credential does not contain an issued client ID; reconnect ChatGPT",
            ));
        }
        let fields = [
            ("grant_type", "refresh_token"),
            ("client_id", client),
            ("refresh_token", text(credential, "refresh")),
            ("resource", RESOURCE),
        ];
        let token = self.openai_token(&fields, signal)?;
        self.openai_credential(&token, client)
    }

    fn openai_token(&self, fields: &[(&str, &str)], signal: &CancelToken) -> Result<Value, AuthFailure> {
        let response = self.send(form_for_json(TOKEN_URL, fields), signal)?;
        let json = json_or_null(&response);
        if !ok(&response) {
            return Err(AuthFailure::new(format!(
                "OpenAI OAuth token request failed with status {}{}",
                response.status,
                error_code(&json)
            )));
        }
        Ok(json)
    }

    fn openai_credential(&self, token: &Value, client: &str) -> Result<Credential, AuthFailure> {
        let invalid = |field: &str| AuthFailure::new(format!("OpenAI OAuth token response has invalid {field}"));
        let required =
            |field: &str| filled(token, field).filter(|value| !value.trim().is_empty()).ok_or_else(|| invalid(field));
        let (access, refresh, scope) = (required("access_token")?, required("refresh_token")?, required("scope")?);
        let seconds = positive(token, "expires_in").ok_or_else(|| invalid("expires_in"))?;
        let scopes: Vec<&str> = scope.split_whitespace().collect();
        if !scopes.contains(&DIRECT_TOKEN_SCOPE) {
            return Err(AuthFailure::new(format!("OpenAI OAuth grant did not include {DIRECT_TOKEN_SCOPE}")));
        }
        let mut credential = oauth(&access, &refresh, self.expires_in(seconds, EXPIRY_MARGIN_MS));
        credential.insert("clientId", Value::from(client));
        credential.insert("scopes", Value::Array(scopes.into_iter().map(Value::from).collect()));
        Ok(Value::Object(credential))
    }
}
