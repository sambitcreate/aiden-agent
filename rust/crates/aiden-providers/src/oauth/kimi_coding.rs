//! `auth/oauth/kimi-coding.js`: a Kimi Code subscription, with a device code.

use std::time::Duration;

use aiden_core::EnvSnapshot;
use aiden_json::Value;

use super::device_code::{DevicePolling, Poll, poll_device_code};
use super::shared::{error_code, filled, form_for_json, json_or_null, ok, positive, trusted_http_url};
use super::{ProviderOAuth, oauth, text};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction};
use crate::pi_remote_catalog::{CancelToken, Credential};

const CLIENT_ID: &str = "17e5f671-d194-4dfb-9706-5516cb48c098";
const DEFAULT_HOST: &str = "https://auth.kimi.com";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const DEVICE_CODE_TIMEOUT_SECONDS: f64 = 15.0 * 60.0;
const DEFAULT_POLL_INTERVAL_SECONDS: f64 = 5.0;
const REFRESH_MAX_RETRIES: u32 = 3;

/// `getOauthHost`.
pub(super) fn host(env: &EnvSnapshot) -> String {
    let set = |name| env.get(name).filter(|host| !host.is_empty());
    let host = set("KIMI_CODE_OAUTH_HOST").or_else(|| set("KIMI_OAUTH_HOST")).unwrap_or(DEFAULT_HOST);
    host.trim_end_matches('/').to_owned()
}

impl ProviderOAuth {
    pub(super) fn login_kimi_coding(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let start = format!("{}/api/oauth/device_authorization", self.kimi_host);
        let response = self.send(form_for_json(&start, &[("client_id", CLIENT_ID)]), &signal)?;
        let json = json_or_null(&response);
        if !ok(&response) {
            return Err(AuthFailure::new(format!(
                "Kimi Code device authorization failed with status {}{}",
                response.status,
                error_code(&json)
            )));
        }
        let (Some(device_code), Some(user_code), Some(_), Some(page)) = (
            filled(&json, "device_code"),
            filled(&json, "user_code"),
            trusted_http_url(json.get("verification_uri")),
            trusted_http_url(json.get("verification_uri_complete")),
        ) else {
            return Err(AuthFailure::new("Invalid Kimi Code device authorization response"));
        };
        let interval = positive(&json, "interval").unwrap_or(DEFAULT_POLL_INTERVAL_SECONDS);
        let expires_in = positive(&json, "expires_in").unwrap_or(DEVICE_CODE_TIMEOUT_SECONDS);
        interaction.notify(AuthEvent::DeviceCode {
            user_code,
            verification_uri: page,
            interval_seconds: Some(interval),
            expires_in_seconds: Some(expires_in),
        })?;
        let polling = DevicePolling {
            now_ms: self.now_ms.as_ref(),
            pause: self.pause.as_ref(),
            interval_seconds: Some(interval),
            expires_in_seconds: Some(expires_in),
            wait_before_first_poll: true,
        };
        let token = format!("{}/api/oauth/token", self.kimi_host);
        let fields =
            [("client_id", CLIENT_ID), ("device_code", device_code.as_str()), ("grant_type", DEVICE_CODE_GRANT)];
        poll_device_code(&polling, &signal, || {
            let response = self.send(form_for_json(&token, &fields), &signal)?;
            let json = json_or_null(&response);
            if ok(&response) && json.get("access_token").and_then(Value::as_str).is_some() {
                return self.kimi_credential(&json, "poll").map(Poll::Complete);
            }
            match json.get("error").and_then(Value::as_str).filter(|_| response.status < 500) {
                Some("authorization_pending") => Ok(Poll::Pending),
                Some("slow_down") => Ok(Poll::SlowDown(positive(&json, "interval"))),
                Some("expired_token") => {
                    Err(AuthFailure::new("Kimi Code device authorization expired. Please restart login."))
                }
                Some("access_denied") => Err(AuthFailure::new("Kimi Code login was denied.")),
                _ => Err(AuthFailure::new(format!(
                    "Kimi Code device token request failed with status {}{}",
                    response.status,
                    error_code(&json)
                ))),
            }
        })
    }

    /// Retries what may pass (no network, a busy or failing server); a refused token fails at once.
    pub(super) fn refresh_kimi_coding(
        &self,
        credential: &Credential,
        signal: &CancelToken,
    ) -> Result<Credential, AuthFailure> {
        let url = format!("{}/api/oauth/token", self.kimi_host);
        let fields =
            [("client_id", CLIENT_ID), ("grant_type", "refresh_token"), ("refresh_token", text(credential, "refresh"))];
        let mut attempt = 0;
        loop {
            let failure = match self.send(form_for_json(&url, &fields), signal) {
                Err(failure) => failure,
                Ok(response) => {
                    let json = json_or_null(&response);
                    if ok(&response) {
                        return self.kimi_credential(&json, "refresh");
                    }
                    let error = json.get("error").and_then(Value::as_str);
                    if matches!(response.status, 401 | 403) || error == Some("invalid_grant") {
                        return Err(AuthFailure::new(format!(
                            "Kimi Code token refresh unauthorized (status {})",
                            response.status
                        )));
                    }
                    let failure = AuthFailure::new(format!(
                        "Kimi Code token refresh failed with status {}{}",
                        response.status,
                        error_code(&json)
                    ));
                    if response.status != 429 && response.status < 500 {
                        return Err(failure);
                    }
                    failure
                }
            };
            if attempt == REFRESH_MAX_RETRIES || signal.is_aborted() {
                return Err(failure);
            }
            (self.pause)(Duration::from_secs(1 << attempt), signal);
            attempt += 1;
        }
    }

    fn kimi_credential(&self, json: &Value, operation: &str) -> Result<Credential, AuthFailure> {
        match (filled(json, "access_token"), filled(json, "refresh_token"), positive(json, "expires_in")) {
            (Some(access), Some(refresh), Some(seconds)) => {
                Ok(Value::Object(oauth(&access, &refresh, self.expires_in(seconds, 0))))
            }
            _ => Err(AuthFailure::new(format!("Kimi Code token {operation} response missing fields"))),
        }
    }
}
