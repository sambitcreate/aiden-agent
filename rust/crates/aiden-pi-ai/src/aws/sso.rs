//! A profile of IAM Identity Center (`@aws-sdk/credential-provider-sso`, `@aws-sdk/token-providers`):
//! the token that `aws sso login` left behind, exchanged for keys.

use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

use aiden_fs::durable::{WriteAtomic, write_file_atomic};
use aiden_json::{Object, Value};
use aiden_shared::redaction::register_secret_values;
use sha1::{Digest as _, Sha1};

use super::credentials::{Chain, Credentials, Failure, Found, SERVICE_TIMEOUT};
use super::dns_suffix;
use super::profiles::Section;
use crate::credential_http::{CredentialRequest, date_ms, encode_uri, hex, iso_date, send};

/// `EXPIRE_WINDOW_MS`: a token that lasts less is renewed.
const RENEW_WITHIN_MS: f64 = 5.0 * 60.0 * 1000.0;

/// One renewal at a time: a renewal can spend the token that the next one would send.
static RENEWAL: Mutex<()> = Mutex::new(());

/// The token file of a session or a start address (`getSSOTokenFilepath`).
fn token_file(chain: &Chain<'_>, id: &str) -> PathBuf {
    let name = hex(&Sha1::digest(id.as_bytes()));
    chain.aws_folder().join("sso").join("cache").join(format!("{name}.json"))
}

fn read_token(path: &std::path::Path) -> Option<Object> {
    aiden_json::parse(&std::fs::read_to_string(path).ok()?).ok()?.as_object().cloned()
}

fn part<'t>(token: &'t Object, name: &str) -> Option<&'t str> {
    token.get(name).and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn renew(chain: &Chain<'_>, path: &std::path::Path, token: &Object, region: &str) -> Option<String> {
    let mut asked = Object::new();
    for name in ["clientId", "clientSecret", "refreshToken"] {
        asked.insert(name, Value::from(part(token, name)?));
    }
    asked.insert("grantType", Value::from("refresh_token"));
    let base = chain.service("AWS_ENDPOINT_URL_SSO_OIDC", format!("oidc.{region}.{}", dns_suffix(region)));
    let reply = send(&CredentialRequest {
        method: "POST",
        url: &format!("{base}/token"),
        headers: &[("content-type".to_owned(), "application/json".to_owned())],
        body: Some(&aiden_json::to_string(&Value::Object(asked))),
        timeout: SERVICE_TIMEOUT,
    })
    .ok()
    .filter(crate::credential_http::CredentialReply::ok)?
    .json()?;
    let access = reply.get("accessToken").and_then(Value::as_str)?;
    let lasts = reply.get("expiresIn").and_then(Value::as_f64)?;
    let mut renewed = token.clone();
    renewed.insert("accessToken", Value::from(access));
    renewed.insert("expiresAt", Value::from(iso_date(chain.now_ms + lasts * 1000.0)));
    // The SDK drops the old one here, and the next renewal then has none.
    if let Some(refresh) = reply.get("refreshToken").and_then(Value::as_str) {
        renewed.insert("refreshToken", Value::from(refresh));
    }
    let text = aiden_json::to_string_pretty(&Value::Object(renewed));
    // Without the file the token is still good for this request.
    write_file_atomic(path, text.as_bytes(), WriteAtomic { mode: Some(0o600), ..WriteAtomic::default() }).ok();
    Some(access.to_owned())
}

/// `resolveSsoCredentials`: `section` is the profile `name`.
pub(super) fn credentials(chain: &Chain<'_>, name: &str, section: &Section) -> Found {
    const REPAIR: &str = "To refresh this SSO session run 'aws sso login' with the corresponding profile.";
    let session_name = section.get("sso_session");
    let session = session_name.and_then(|session| chain.profiles.sso_session(session));
    if let (Some(session_name), None) = (session_name, session) {
        return Err(Failure::next(format!(
            "Sso session '{session_name}' could not be found in shared credentials file."
        )));
    }
    let setting = |key: &str| {
        let own = section.get(key);
        if key == "sso_region" || key == "sso_start_url" {
            session.map_or(own, |session| session.get(key))
        } else {
            own
        }
    };
    let (Some(start_url), Some(account), Some(region), Some(role)) =
        (setting("sso_start_url"), setting("sso_account_id"), setting("sso_region"), setting("sso_role_name"))
    else {
        return Err(Failure::last(format!(
            "Profile {name} is configured with invalid SSO credentials. Required parameters \"sso_account_id\", \
             \"sso_region\", \"sso_role_name\", \"sso_start_url\"."
        )));
    };

    let path = token_file(chain, session_name.unwrap_or(start_url));
    let missing = || {
        Failure::next(format!(
            "The SSO session token associated with profile={name} was not found or is invalid. {REPAIR}"
        ))
    };
    let lasts = |token: &Object| part(token, "expiresAt").and_then(date_ms).map(|expires| expires - chain.now_ms);
    let mut token = read_token(&path).ok_or_else(missing)?;
    let mut access = None;
    if session_name.is_some() && lasts(&token).ok_or_else(missing)? <= RENEW_WITHIN_MS {
        let _one = RENEWAL.lock().unwrap_or_else(PoisonError::into_inner);
        token = read_token(&path).ok_or_else(missing)?;
        if lasts(&token).ok_or_else(missing)? <= RENEW_WITHIN_MS {
            access = renew(chain, &path, &token, region);
        }
    }
    let access = match access {
        Some(renewed) => renewed,
        None if lasts(&token).ok_or_else(missing)? > 0.0 => part(&token, "accessToken").ok_or_else(missing)?.to_owned(),
        None => {
            return Err(Failure::next(format!("The SSO session associated with this profile has expired. {REPAIR}")));
        }
    };
    register_secret_values("aws", [&access]);

    let base = chain.service("AWS_ENDPOINT_URL_SSO", format!("portal.sso.{region}.{}", dns_suffix(region)));
    let reply = send(&CredentialRequest {
        method: "GET",
        url: &format!(
            "{base}/federation/credentials?role_name={}&account_id={}",
            encode_uri(role),
            encode_uri(account)
        ),
        headers: &[("x-amz-sso_bearer_token".to_owned(), access)],
        body: None,
        timeout: SERVICE_TIMEOUT,
    })
    .map_err(Failure::next)?;
    if !reply.ok() {
        return Err(Failure::next(reply.refusal(&["message", "Message"])));
    }
    let answer = reply.json();
    let keys = answer.as_ref().and_then(|answer| answer.get("roleCredentials"));
    keys.and_then(|keys| Credentials::from_json(keys, ["accessKeyId", "secretAccessKey", "sessionToken"]))
        .ok_or_else(|| Failure::next("SSO returns an invalid temporary credential."))
}
