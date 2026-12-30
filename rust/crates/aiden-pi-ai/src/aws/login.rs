//! A profile of `aws login` (`@aws-sdk/credential-provider-login`): keys that the AWS CLI wrote, and
//! that are renewed with a proof signed by the key beside them.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use aiden_core::{IdSource as _, RandomIds};
use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_json::{Object, Value};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{Signature, SigningKey};
use sha2::{Digest as _, Sha256};

use super::credentials::{Chain, Credentials, Failure, Found, SERVICE_TIMEOUT};
use super::dns_suffix;
use crate::credential_http::{CredentialRequest, date_ms, hex, iso_date, send};

/// `REFRESH_THRESHOLD`.
const RENEW_WITHIN_MS: f64 = 5.0 * 60.0 * 1000.0;
const SIGN_IN_AGAIN: &str = "Please re-authenticate using `aws login`.";

/// One renewal at a time: each spends the token that the next one needs.
static RENEWAL: Mutex<()> = Mutex::new(());

fn token_file(chain: &Chain<'_>, session: &str) -> PathBuf {
    let folder = chain
        .env
        .from_environment("AWS_LOGIN_CACHE_DIRECTORY")
        .map_or_else(|| chain.aws_folder().join("login").join("cache"), PathBuf::from);
    folder.join(format!("{}.json", hex(&Sha256::digest(session.as_bytes()))))
}

fn load(path: &Path) -> Result<Object, Failure> {
    let failed = |reason: String| {
        Failure::last(format!("Failed to load token from {}: {reason}. {SIGN_IN_AGAIN}", path.display()))
    };
    let text = std::fs::read_to_string(path).map_err(|error| failed(error.to_string()))?;
    let token = aiden_json::parse(&text).ok().and_then(|token| token.as_object().cloned());
    let token = token.ok_or_else(|| failed("it is not JSON".to_owned()))?;
    let missing: Vec<&str> = ["accessToken", "clientId", "refreshToken", "dpopKey"]
        .into_iter()
        .filter(|name| token.get(name).is_none_or(|value| value.is_null() || value.as_str() == Some("")))
        .collect();
    if missing.is_empty() { Ok(token) } else { Err(failed(format!("missing fields: {}", missing.join(", ")))) }
}

fn keys(token: &Object) -> Option<Credentials> {
    Credentials::from_json(token.get("accessToken")?, ["accessKeyId", "secretAccessKey", "sessionToken"])
}

/// How long the keys still last.
fn lasts(token: &Object, now_ms: f64) -> f64 {
    let expires = token.get("accessToken").and_then(|keys| keys.get("expiresAt")).and_then(Value::as_str);
    expires.and_then(date_ms).map_or(0.0, |expires| expires - now_ms)
}

fn encoded(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(aiden_json::to_string(value))
}

/// `generateDpop`: that whoever asks has the key of the session.
fn proof(pem: &str, url: &str, now_ms: f64) -> Option<String> {
    let key = SigningKey::from(p256::SecretKey::from_sec1_pem(pem).ok()?);
    let point = key.verifying_key().to_sec1_point(false);
    let coordinate = |bytes: &[u8]| Value::from(URL_SAFE_NO_PAD.encode(bytes));
    let object = |pairs: Vec<(&'static str, Value)>| Value::Object(pairs.into_iter().collect());
    let jwk = object(vec![
        ("kty", Value::from("EC")),
        ("crv", Value::from("P-256")),
        ("x", coordinate(point.x()?)),
        ("y", coordinate(point.y()?)),
    ]);
    let header = object(vec![("alg", Value::from("ES256")), ("typ", Value::from("dpop+jwt")), ("jwk", jwk)]);
    let payload = object(vec![
        ("jti", Value::from(RandomIds.uuid())),
        ("htm", Value::from("POST")),
        ("htu", Value::from(url)),
        ("iat", Value::from((now_ms / 1000.0).floor())),
    ]);
    let message = format!("{}.{}", encoded(&header), encoded(&payload));
    let signature: Signature = key.sign(message.as_bytes());
    Some(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes())))
}

/// The address that renews keys (`signin`'s endpoint rules).
fn sign_in_host(region: &str) -> String {
    match dns_suffix(region) {
        "amazonaws.com" if region.starts_with("us-gov-") => format!("{region}.signin.amazonaws-us-gov.com"),
        "amazonaws.com" => format!("{region}.signin.aws.amazon.com"),
        "amazonaws.com.cn" => format!("{region}.signin.amazonaws.cn"),
        "amazonaws.eu" => format!("{region}.signin.amazonaws-eusc.eu"),
        other => format!("{region}.signin.{other}"),
    }
}

/// The new token, or why there is none and whether signing in again is the only way out.
fn renew(chain: &Chain<'_>, token: &Object, region: &str) -> Result<Object, (String, bool)> {
    let text = |name: &str| token.get(name).and_then(Value::as_str).unwrap_or_default();
    let base = chain.service("AWS_ENDPOINT_URL_SIGNIN", sign_in_host(region));
    let url = format!("{base}/v1/token");
    let proof = proof(text("dpopKey"), &url, chain.now_ms)
        .ok_or_else(|| ("Failed to generate Dpop proof: the key is not readable".to_owned(), true))?;
    let mut asked = Object::new();
    asked.insert("clientId", Value::from(text("clientId")));
    asked.insert("grantType", Value::from("refresh_token"));
    asked.insert("refreshToken", Value::from(text("refreshToken")));
    let reply = send(&CredentialRequest {
        method: "POST",
        url: &url,
        headers: &[("content-type".to_owned(), "application/json".to_owned()), ("dpop".to_owned(), proof)],
        body: Some(&aiden_json::to_string(&Value::Object(asked))),
        timeout: SERVICE_TIMEOUT,
    })
    .map_err(|error| (error, false))?;
    let answer = reply.json().unwrap_or_default();
    if !reply.ok() {
        return Err(match answer.get("error").and_then(Value::as_str) {
            Some("TOKEN_EXPIRED") => ("Your session has expired. Please reauthenticate.".to_owned(), true),
            Some("USER_CREDENTIALS_CHANGED") => (
                "Unable to refresh credentials because of a change in your password. Please reauthenticate with \
                 your new password."
                    .to_owned(),
                true,
            ),
            Some("INSUFFICIENT_PERMISSIONS") => (
                "Unable to refresh credentials due to insufficient permissions. You may be missing permission for \
                 the 'CreateOAuth2Token' action."
                    .to_owned(),
                true,
            ),
            _ => (reply.refusal(&["message", "Message"]), false),
        });
    }
    let refresh = answer.get("refreshToken").and_then(Value::as_str);
    let (Some(new), Some(refresh)) = (answer.get("accessToken").and_then(Value::as_object), refresh) else {
        return Err(("Token refresh response missing required fields".to_owned(), true));
    };
    let mut access = token.get("accessToken").and_then(Value::as_object).cloned().unwrap_or_default();
    for name in ["accessKeyId", "secretAccessKey", "sessionToken"] {
        let value = new.get(name).and_then(Value::as_str);
        let value = value.ok_or_else(|| ("Token refresh response missing required fields".to_owned(), true))?;
        access.insert(name, Value::from(value));
    }
    let seconds = answer.get("expiresIn").and_then(Value::as_f64).unwrap_or(900.0);
    access.insert("expiresAt", Value::from(iso_date(chain.now_ms + seconds * 1000.0)));
    let mut renewed = token.clone();
    renewed.insert("accessToken", Value::Object(access));
    renewed.insert("refreshToken", Value::from(refresh));
    Ok(renewed)
}

/// `LoginCredentialsFetcher.loadCredentials` for the session of a profile.
pub(super) fn credentials(chain: &Chain<'_>, session: &str, region: &str) -> Found {
    let path = token_file(chain, session);
    let unusable = || Failure::last(format!("Failed to load a token for session {session}. {SIGN_IN_AGAIN}"));
    let token = load(&path)?;
    if lasts(&token, chain.now_ms) > RENEW_WITHIN_MS {
        return keys(&token).ok_or_else(unusable);
    }
    let _one = RENEWAL.lock().unwrap_or_else(PoisonError::into_inner);
    // Another request may have renewed it by now.
    let token = load(&path)?;
    let left = lasts(&token, chain.now_ms);
    if left > RENEW_WITHIN_MS {
        return keys(&token).ok_or_else(unusable);
    }
    match renew(chain, &token, region) {
        Ok(renewed) => {
            let text = aiden_json::to_string_pretty(&Value::Object(renewed.clone()));
            // The old token is spent: losing the new one would end the session.
            write_file_atomic(&path, text.as_bytes(), WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() })
                .map_err(|error| {
                    Failure::last(format!("Failed to save the renewed token: {error}. {SIGN_IN_AGAIN}"))
                })?;
            keys(&renewed).ok_or_else(unusable)
        }
        Err((message, true)) => Err(Failure::last(message)),
        Err((message, false)) if left <= 0.0 => {
            Err(Failure::last(format!("Failed to refresh token: {message}. {SIGN_IN_AGAIN}")))
        }
        // The keys that are there still work for a moment.
        Err(_) => keys(&token).ok_or_else(unusable),
    }
}
