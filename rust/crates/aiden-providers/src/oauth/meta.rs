//! `auth/oauth/meta.js`: a Muse subscription, with a device code.
//!
//! The identity token a sign-in returns cannot be used for inference; it is exchanged for a Model
//! API key that lives about a day. The identity token is kept as `refresh` and the key as
//! `access`, so an expired key is minted again like any refresh. The identity token itself cannot
//! be renewed.

use aiden_json::Value;

use super::device_code::{DevicePolling, Poll, poll_device_code};
use super::shared::{error_code, filled, form_for_json, json_or_null, ok, positive, post, trusted_http_url};
use super::{ProviderOAuth, oauth, progress};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction};
use crate::pi_remote_catalog::{CancelToken, Credential};

/// Muse Code CLI client id.
const CLIENT_ID: &str = "1031625952748946";
const DEVICE_AUTHORIZATION_URL: &str = "https://auth.meta.com/oidc/device/authorization/";
const DEVICE_TOKEN_URL: &str = "https://auth.meta.com/oidc/device/token/";
const API_KEY_MINT_URL: &str = "https://api.meta.ai/muse-code/key";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const API_KEY_LIFETIME_SECONDS: f64 = 24.0 * 60.0 * 60.0;

impl ProviderOAuth {
    pub(super) fn login_meta(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let response = self.send(form_for_json(DEVICE_AUTHORIZATION_URL, &[("client_id", CLIENT_ID)]), &signal)?;
        let json = json_or_null(&response);
        if !ok(&response) {
            return Err(AuthFailure::new(format!(
                "Meta device authorization failed with status {}{}",
                response.status,
                error_code(&json)
            )));
        }
        let page = trusted_http_url(json.get("verification_uri_complete"))
            .or_else(|| trusted_http_url(json.get("verification_uri")));
        let (Some(device_code), Some(user_code), Some(page)) =
            (filled(&json, "device_code"), filled(&json, "user_code"), page)
        else {
            return Err(AuthFailure::new("Invalid Meta device authorization response"));
        };
        let (interval_seconds, expires_in_seconds) = (positive(&json, "interval"), positive(&json, "expires_in"));
        interaction.notify(AuthEvent::DeviceCode {
            user_code,
            verification_uri: page,
            interval_seconds,
            expires_in_seconds,
        })?;
        let polling = DevicePolling {
            now_ms: self.now_ms.as_ref(),
            pause: self.pause.as_ref(),
            interval_seconds,
            expires_in_seconds,
            wait_before_first_poll: true,
        };
        let fields =
            [("grant_type", DEVICE_CODE_GRANT), ("device_code", device_code.as_str()), ("client_id", CLIENT_ID)];
        let identity = poll_device_code(&polling, &signal, || {
            let response = self.send(form_for_json(DEVICE_TOKEN_URL, &fields), &signal)?;
            let json = json_or_null(&response);
            if let Some(token) = filled(&json, "access_token").filter(|_| ok(&response)) {
                return Ok(Poll::Complete(token));
            }
            match json.get("error").and_then(Value::as_str) {
                Some("authorization_pending") => Ok(Poll::Pending),
                Some("slow_down") => Ok(Poll::SlowDown(positive(&json, "interval"))),
                Some("access_denied") => Err(AuthFailure::new("Meta login was denied.")),
                Some("expired_token") => {
                    Err(AuthFailure::new("Meta device authorization expired. Please restart login."))
                }
                _ => Err(AuthFailure::new(format!(
                    "Meta device token request failed with status {}{}",
                    response.status,
                    error_code(&json)
                ))),
            }
        })?;
        progress(interaction, "Enabling Meta Model API access...")?;
        self.mint_meta_key(&identity, &signal)
    }

    /// `mintApiKey`: also the refresh.
    pub(super) fn mint_meta_key(&self, identity: &str, signal: &CancelToken) -> Result<Credential, AuthFailure> {
        let bearer = format!("Bearer {identity}");
        let headers = [
            ("accept", "application/json"),
            ("authorization", bearer.as_str()),
            ("content-type", "application/json"),
            ("x-api-version", "1.0.0"),
        ];
        let response = self.send(post(API_KEY_MINT_URL, &headers, "{}".to_owned()), signal)?;
        let json = json_or_null(&response);
        if matches!(response.status, 401 | 403) {
            return Err(AuthFailure::new(format!(
                "Meta session expired (status {}). Sign in to Meta again.",
                response.status
            )));
        }
        if !ok(&response) {
            return Err(AuthFailure::new(format!(
                "Meta API key mint failed with status {}{}",
                response.status,
                error_code(&json)
            )));
        }
        let key = filled(&json, "api_key").ok_or_else(|| {
            let setup = trusted_http_url(json.get("action_url"));
            let setup = setup.map(|url| format!(" Complete setup at {url}")).unwrap_or_default();
            AuthFailure::new(format!("Meta did not issue an API key.{setup}"))
        })?;
        Ok(Value::Object(oauth(&key, identity, self.expires_in(API_KEY_LIFETIME_SECONDS, 0))))
    }
}
