//! `auth/oauth/xai.js`: a SuperGrok or X Premium subscription, with a device code.

use aiden_json::Value;

use super::device_code::{DevicePolling, Poll, poll_device_code};
use super::shared::{error_code, filled, form_for_json, json_or_null, ok, positive, read_json};
use super::{ProviderOAuth, oauth, text};
use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction};
use crate::pi_remote_catalog::{CancelToken, Credential};

const CLIENT_ID: &str = "b1a00492-073a-47ea-816f-4c329264a828";
const SCOPE: &str = "openid profile email offline_access grok-cli:access api:access";
const DEVICE_CODE_URL: &str = "https://auth.x.ai/oauth2/device/code";
const TOKEN_URL: &str = "https://auth.x.ai/oauth2/token";
const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const EXPIRY_MARGIN_MS: i64 = 5 * 60 * 1_000;
const DEFAULT_TOKEN_LIFETIME_SECONDS: f64 = 3_600.0;

struct Answer {
    ok: bool,
    status: u16,
    body: Value,
}

impl Answer {
    fn failure(&self, action: &str) -> AuthFailure {
        AuthFailure::new(format!("xAI OAuth {action} failed (HTTP {}){}", self.status, error_code(&self.body)))
    }
}

fn invalid(field: &str) -> AuthFailure {
    AuthFailure::new(format!("Invalid xAI OAuth response field: {field}"))
}

fn required(body: &Value, field: &str) -> Result<String, AuthFailure> {
    filled(body, field).ok_or_else(|| invalid(field))
}

/// Only a web page over TLS may be opened for the person.
fn verification_uri(raw: &str) -> Result<String, AuthFailure> {
    let url = url::Url::parse(raw).ok().filter(|url| url.scheme() == "https");
    url.map(|url| url.to_string()).ok_or_else(|| AuthFailure::new("Untrusted verification URI in xAI OAuth response"))
}

impl ProviderOAuth {
    pub(super) fn login_xai(&self, interaction: &AuthInteraction) -> Result<Credential, AuthFailure> {
        let signal = interaction.signal();
        let fields = [("client_id", CLIENT_ID), ("scope", SCOPE), ("referrer", "pi")];
        let answer = self.xai_form(DEVICE_CODE_URL, &fields, &signal)?;
        if !answer.ok {
            return Err(answer.failure("device authorization"));
        }
        let body = &answer.body;
        let interval_seconds = positive(body, "interval");
        let complete = filled(body, "verification_uri_complete").map(|uri| verification_uri(&uri)).transpose()?;
        let device_code = required(body, "device_code")?;
        let user_code = required(body, "user_code")?;
        let page = verification_uri(&required(body, "verification_uri")?)?;
        let expires_in = positive(body, "expires_in").ok_or_else(|| invalid("expires_in"))?;
        interaction.notify(AuthEvent::DeviceCode {
            user_code,
            verification_uri: complete.unwrap_or(page),
            interval_seconds,
            expires_in_seconds: Some(expires_in),
        })?;
        let polling = DevicePolling {
            now_ms: self.now_ms.as_ref(),
            pause: self.pause.as_ref(),
            interval_seconds,
            expires_in_seconds: Some(expires_in),
            wait_before_first_poll: true,
        };
        let fields =
            [("grant_type", DEVICE_CODE_GRANT), ("client_id", CLIENT_ID), ("device_code", device_code.as_str())];
        poll_device_code(&polling, &signal, || {
            let answer = self.xai_form(TOKEN_URL, &fields, &signal)?;
            if answer.ok {
                return self.xai_credential(&answer.body, None).map(Poll::Complete);
            }
            match answer.body.get("error").and_then(Value::as_str) {
                Some("authorization_pending") => Ok(Poll::Pending),
                Some("slow_down") => Ok(Poll::SlowDown(positive(&answer.body, "interval"))),
                Some("access_denied" | "authorization_denied") => {
                    Err(AuthFailure::new("xAI device authorization was denied"))
                }
                Some("expired_token") => Err(AuthFailure::new("xAI device code expired")),
                _ => Err(answer.failure("device token polling")),
            }
        })
    }

    pub(super) fn refresh_xai(&self, credential: &Credential, signal: &CancelToken) -> Result<Credential, AuthFailure> {
        let refresh = text(credential, "refresh");
        let fields = [("grant_type", "refresh_token"), ("client_id", CLIENT_ID), ("refresh_token", refresh)];
        let answer = self.xai_form(TOKEN_URL, &fields, signal)?;
        if !answer.ok {
            return Err(answer.failure("token refresh"));
        }
        self.xai_credential(&answer.body, Some(refresh))
    }

    fn xai_form(&self, url: &str, fields: &[(&str, &str)], signal: &CancelToken) -> Result<Answer, AuthFailure> {
        let response = self.send(form_for_json(url, fields), signal)?;
        if read_json(&response).is_err() {
            return Err(AuthFailure::new(format!("xAI OAuth returned invalid JSON (HTTP {})", response.status)));
        }
        Ok(Answer { ok: ok(&response), status: response.status, body: json_or_null(&response) })
    }

    fn xai_credential(&self, body: &Value, previous_refresh: Option<&str>) -> Result<Credential, AuthFailure> {
        let access = required(body, "access_token")?;
        // xAI may omit refresh_token on refresh when the token is not rotated.
        let refresh = match previous_refresh {
            Some(previous) if body.get("refresh_token").is_none() => previous.to_owned(),
            _ => required(body, "refresh_token")?,
        };
        let seconds = match body.get("expires_in") {
            None => DEFAULT_TOKEN_LIFETIME_SECONDS,
            Some(_) => positive(body, "expires_in").ok_or_else(|| invalid("expires_in"))?,
        };
        Ok(Value::Object(oauth(&access, &refresh, self.expires_in(seconds, EXPIRY_MARGIN_MS))))
    }
}
