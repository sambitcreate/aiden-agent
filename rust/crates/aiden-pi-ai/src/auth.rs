//! What pi's account sign-ins (`auth/oauth/*.js`) share with its catalog. The sign-ins and their
//! refresh are `aiden_providers::oauth`.

use base64::Engine as _;

const ENCODED_CLIENT_ID: &str = "OWQxYzI1MGEtZTYxYi00NGQ5LTg4ZWQtNTk0NGQxOTYyZjVl";

/// The decoded public client id.
pub fn anthropic_client_id() -> String {
    base64::engine::general_purpose::STANDARD
        .decode(ENCODED_CLIENT_ID)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

/// pi's `oauth.toAuth` for a stored OAuth credential: the access token is the API key, and no
/// headers are added (Codex and the other subscription providers).
pub fn oauth_to_auth(credential: &aiden_json::Value) -> Option<aiden_json::Object> {
    let access = credential.get("access").and_then(aiden_json::Value::as_str).filter(|a| !a.is_empty())?;
    let mut auth = aiden_json::Object::new();
    auth.insert("apiKey", aiden_json::Value::from(access));
    Some(auth)
}
