//! `auth/oauth/radius.js`: the Radius gateway. Only the page the person is sent to is discovered;
//! the rest of its sign-in lives on the gateway itself.

use std::io::ErrorKind;

use aiden_core::{IdSource, RandomIds};
use aiden_json::Value;

use super::callback::{Arrived, CallbackError, CallbackOptions, CallbackWait};
use super::device_code::{DevicePolling, Poll, poll_device_code};
use super::shared::{error_code, filled, form_for_json, get, json_or_null, ok, pkce, positive, trusted_http_url};
use super::{ProviderOAuth, choose, oauth, progress, text};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction};
use crate::http::FetchResponse;
use crate::pi_remote_catalog::{CancelToken, Credential};

/// `DEFAULT_RADIUS_GATEWAY`.
const DISCOVERY_URL: &str = "https://radius.pi.dev/v1/oauth";
const TOKEN_URL: &str = "https://radius.pi.dev/v1/oauth/token";
const DEVICE_URL: &str = "https://radius.pi.dev/v1/oauth/device";
const CALLBACK_HOST: &str = "127.0.0.1";
const CALLBACK_PORT: u16 = 1456;
const CALLBACK_PATH: &str = "/oauth/callback";
const REDIRECT_URI: &str = "http://127.0.0.1:1456/oauth/callback";
const EXPIRY_MARGIN_MS: i64 = 60_000;
const CLIENT_ID: &str = "pi-gateway";
const SCOPE: &str = "gateway offline_access";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

fn refused(response: &FetchResponse, action: &str) -> AuthFailure {
    let code = error_code(&json_or_null(response));
    let code = if code.is_empty() { format!(": {}", response.status) } else { code };
    AuthFailure::new(format!("{action} failed{code}"))
}

impl ProviderOAuth {
    pub(super) fn login_radius(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let methods = [
            ("browser", "Sign in with browser (recommended)"),
            ("device-code", "Sign in with device code (when signing in from another device)"),
        ];
        match choose(interaction, "Sign in to Radius:", &methods)?.as_str() {
            "browser" => self.login_radius_browser(interaction),
            "device-code" => self.login_radius_device(interaction),
            method => Err(AuthFailure::new(format!("Unknown Radius sign-in method: {method}"))),
        }
    }

    fn login_radius_browser(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let response = self.send(get(DISCOVERY_URL, &[("accept", "application/json")]), &signal)?;
        if !ok(&response) {
            return Err(AuthFailure::new(format!("Could not load Radius OAuth config: {}", response.status)));
        }
        let mut url = trusted_http_url(json_or_null(&response).get("authorizationEndpoint"))
            .and_then(|url| url::Url::parse(&url).ok())
            .ok_or_else(|| AuthFailure::new("Invalid Radius OAuth config"))?;
        let (verifier, challenge) = pkce();
        let state = RandomIds.uuid();
        url.query_pairs_mut().clear().extend_pairs([
            ("response_type", "code"),
            ("client_id", CLIENT_ID),
            ("redirect_uri", REDIRECT_URI),
            ("scope", SCOPE),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("handoff", "url"),
            ("state", &state),
        ]);
        let gateway = self.clone();
        let options = CallbackOptions::new("Radius", CALLBACK_PATH).with_state(&state).with_complete(move |code, _| {
            let fields = [
                ("grant_type", "authorization_code"),
                ("client_id", CLIENT_ID),
                ("redirect_uri", REDIRECT_URI),
                ("code", code.as_str()),
                ("code_verifier", verifier.as_str()),
            ];
            gateway.radius_token(&fields, None, &signal).map_err(CallbackError::Failed)
        });
        let port = self.callback_port.unwrap_or(CALLBACK_PORT);
        let callback = CallbackWait::start(CALLBACK_HOST, port, options).map_err(|error| {
            let failure = AuthFailure::new("The sign-in callback server could not start.");
            if error.kind() == ErrorKind::AddrInUse { failure.with_code("EADDRINUSE") } else { failure }
        })?;
        progress(interaction, format!("Listening for OAuth callback on {REDIRECT_URI}"))?;
        interaction.notify(AuthEvent::AuthUrl {
            url: url.to_string(),
            instructions: Some("Continue in your browser.".to_owned()),
        })?;
        match callback.wait(interaction, None)? {
            Arrived::Callback(credential) => Ok(credential),
            Arrived::Pasted(_) => Err(AuthFailure::new("OAuth callback did not complete.")),
        }
    }

    fn login_radius_device(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let response = self.send(form_for_json(DEVICE_URL, &[("client_id", CLIENT_ID), ("scope", SCOPE)]), &signal)?;
        if !ok(&response) {
            return Err(refused(&response, "Radius OAuth device authorization"));
        }
        let json = json_or_null(&response);
        let (Some(device_code), Some(user_code), Some(expires_in)) =
            (filled(&json, "device_code"), filled(&json, "user_code"), positive(&json, "expires_in"))
        else {
            return Err(AuthFailure::new("Radius OAuth device authorization response is missing required fields"));
        };
        let verification_uri = trusted_http_url(json.get("verification_uri")).ok_or_else(|| {
            AuthFailure::new("Untrusted verification_uri in Radius OAuth device authorization response")
        })?;
        let interval = json.get("interval").and_then(Value::as_f64).filter(|seconds| seconds.is_finite());
        interaction.notify(AuthEvent::DeviceCode {
            user_code,
            verification_uri,
            interval_seconds: interval,
            expires_in_seconds: Some(expires_in),
        })?;
        let polling = DevicePolling {
            now_ms: self.now_ms.as_ref(),
            pause: self.pause.as_ref(),
            interval_seconds: interval,
            expires_in_seconds: Some(expires_in),
            wait_before_first_poll: false,
        };
        let fields =
            [("grant_type", DEVICE_CODE_GRANT), ("client_id", CLIENT_ID), ("device_code", device_code.as_str())];
        poll_device_code(&polling, &signal, || {
            let response = self.send(form_for_json(TOKEN_URL, &fields), &signal)?;
            if ok(&response) {
                return self.radius_credential(&response, None).map(Poll::Complete);
            }
            match json_or_null(&response).get("error").and_then(Value::as_str) {
                Some("authorization_pending") => Ok(Poll::Pending),
                Some("slow_down") => Ok(Poll::SlowDown(None)),
                Some("expired_token") => Err(AuthFailure::new("Device authorization expired.")),
                Some("access_denied") => Err(AuthFailure::new("Device authorization was denied.")),
                _ => Err(refused(&response, "Radius OAuth token request")),
            }
        })
    }

    pub(super) fn refresh_radius(
        &self,
        credential: &Credential,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let refresh = text(credential, "refresh");
        let fields = [("grant_type", "refresh_token"), ("client_id", CLIENT_ID), ("refresh_token", refresh)];
        self.radius_token(&fields, Some(refresh), signal)
    }

    fn radius_token(
        &self,
        fields: &[(&str, &str)],
        previous_refresh: Option<&str>,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let response = self.send(form_for_json(TOKEN_URL, fields), signal)?;
        if !ok(&response) {
            return Err(refused(&response, "Radius OAuth token request"));
        }
        self.radius_credential(&response, previous_refresh)
    }

    fn radius_credential(
        &self,
        response: &FetchResponse,
        previous_refresh: Option<&str>,
    ) -> Result<Credential, AuthFailure> {
        let json = json_or_null(response);
        let refresh = filled(&json, "refresh_token").or_else(|| previous_refresh.map(str::to_owned));
        let (Some(access), Some(refresh), Some(seconds)) =
            (filled(&json, "access_token"), refresh, positive(&json, "expires_in"))
        else {
            return Err(AuthFailure::new("Radius OAuth token response is missing required fields"));
        };
        let mut credential = oauth(&access, &refresh, self.expires_in(seconds, EXPIRY_MARGIN_MS));
        if let Some(scope) = filled(&json, "scope") {
            credential.insert("scope", Value::from(scope));
        }
        Ok(Value::Object(credential))
    }
}
