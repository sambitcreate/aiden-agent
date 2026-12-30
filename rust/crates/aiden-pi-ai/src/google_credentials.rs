//! Google Cloud's Application Default Credentials, as `google-auth-library` reads them: what
//! `gcloud auth application-default login` leaves behind, or the key file of a service account. Both
//! are exchanged for a token of one hour.

use std::path::PathBuf;
use std::time::Duration;

use aiden_json::{Object, Value};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rustls::SignatureScheme;
use rustls_pki_types::PrivateKeyDer;
use rustls_pki_types::pem::PemObject as _;

use crate::credential_http::{CredentialReply, CredentialRequest, encode_uri};
use crate::provider_env::ProviderEnv;

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
const TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN: &str = "Run `gcloud auth application-default login`";

/// Sends one request to Google ([`crate::credential_http::send`]).
pub type Exchange<'a> = &'a dyn Fn(&CredentialRequest<'_>) -> Result<CredentialReply, String>;

/// The file with the credentials: the one a person names, or the one of `gcloud`.
pub fn credentials_file(env: &ProviderEnv) -> PathBuf {
    let home = || PathBuf::from(env.from_environment("HOME").or(env.from_environment("USERPROFILE")).unwrap_or("/"));
    if let Some(path) = env.get("GOOGLE_APPLICATION_CREDENTIALS") {
        return path.strip_prefix("~/").map_or_else(|| PathBuf::from(path), |rest| home().join(rest));
    }
    let settings = env.from_environment("APPDATA").filter(|_| cfg!(windows)).map(PathBuf::from);
    settings.unwrap_or_else(|| home().join(".config")).join("gcloud").join("application_default_credentials.json")
}

fn text<'v>(value: &'v Value, name: &str) -> Option<&'v str> {
    value.get(name).and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn required<'v>(file: &'v Value, name: &str) -> Result<&'v str, String> {
    text(file, name).ok_or_else(|| format!("The Google Cloud credentials file has no {name}."))
}

/// What Google said: `{error, error_description}` or `{error: {message}}`.
fn refusal(reply: &CredentialReply) -> String {
    let body = reply.json().unwrap_or_default();
    let error = body.get("error").unwrap_or(&Value::Null);
    let said = match (error.as_str(), text(&body, "error_description")) {
        (Some(code), Some(description)) => Some(format!("{code}: {description}")),
        (Some(code), None) => Some(code.to_owned()),
        (None, _) => text(error, "message").map(str::to_owned),
    };
    said.unwrap_or_else(|| format!("the server answered with status {}", reply.status))
}

fn form(fields: &[(&str, &str)]) -> String {
    let encode = |value: &str| encode_uri(value).replace("%20", "+").replace('~', "%7E").replace("%2A", "*");
    fields.iter().map(|(name, value)| format!("{name}={}", encode(value))).collect::<Vec<_>>().join("&")
}

/// One request; `field` of the answer is the token.
fn token(
    send: Exchange<'_>,
    url: &str,
    headers: &[(String, String)],
    body: &str,
    field: &str,
) -> Result<String, String> {
    let request = CredentialRequest { method: "POST", url, headers, body: Some(body), timeout: TIMEOUT };
    let reply = send(&request).map_err(|error| format!("Google Cloud could not be reached: {error}"))?;
    if !reply.ok() {
        let said = refusal(&reply);
        let hint = if said.starts_with("invalid_grant") { format!(" {SIGN_IN} again.") } else { String::new() };
        return Err(format!("Google Cloud refused the sign-in: {said}.{hint}"));
    }
    let answer = reply.json().unwrap_or_default();
    text(&answer, field).map(str::to_owned).ok_or_else(|| "Google Cloud sent no access token.".to_owned())
}

fn form_type() -> [(String, String); 1] {
    [("content-type".to_owned(), "application/x-www-form-urlencoded;charset=UTF-8".to_owned())]
}

/// The signed statement of a service account that it wants a token (`getJwsSign`).
fn assertion(file: &Value, now_ms: f64) -> Result<String, String> {
    let now = (now_ms / 1000.0).floor();
    let mut claims = Object::new();
    claims.insert("iss", Value::from(required(file, "client_email")?));
    claims.insert("scope", Value::from(SCOPE));
    claims.insert("aud", Value::from(TOKEN_URL));
    claims.insert("exp", Value::from(now + 3600.0));
    claims.insert("iat", Value::from(now));
    let part = |text: &str| URL_SAFE_NO_PAD.encode(text);
    let signed = format!("{}.{}", part(r#"{"alg":"RS256"}"#), part(&aiden_json::to_string(&Value::Object(claims))));

    let unusable = "The private key of the Google Cloud service account can't be used.";
    let key = PrivateKeyDer::from_pem_slice(required(file, "private_key")?.as_bytes()).map_err(|_| unusable)?;
    let key = aiden_net_trust::ring_provider().key_provider.load_private_key(key).map_err(|_| unusable)?;
    let signer = key.choose_scheme(&[SignatureScheme::RSA_PKCS1_SHA256]).ok_or(unusable)?;
    let signature = signer.sign(signed.as_bytes()).map_err(|_| unusable)?;
    Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

fn with_project(token: String, file: &Value) -> Vec<(String, String)> {
    let mut headers = vec![("authorization".to_owned(), format!("Bearer {token}"))];
    let quota = text(file, "quota_project_id").map(|project| ("x-goog-user-project".to_owned(), project.to_owned()));
    headers.extend(quota);
    headers
}

/// The headers of a person or a service account.
fn direct(file: &Value, now_ms: f64, send: Exchange<'_>) -> Result<Vec<(String, String)>, String> {
    let body = match text(file, "type") {
        Some("authorized_user") => form(&[
            ("refresh_token", required(file, "refresh_token")?),
            ("client_id", required(file, "client_id")?),
            ("client_secret", required(file, "client_secret")?),
            ("grant_type", "refresh_token"),
        ]),
        Some("service_account") => form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", &assertion(file, now_ms)?),
        ]),
        Some(other) => return Err(format!("Google Cloud credentials of the type {other} are not supported.")),
        None => return Err("The Google Cloud credentials file doesn't say what it is.".to_owned()),
    };
    Ok(with_project(token(send, TOKEN_URL, &form_type(), &body, "access_token")?, file))
}

/// A person or a service account that acts as another service account.
fn impersonated(file: &Value, now_ms: f64, send: Exchange<'_>) -> Result<Vec<(String, String)>, String> {
    let url = required(file, "service_account_impersonation_url")?;
    let target = url.rsplit('/').next().and_then(|last| last.strip_suffix(":generateAccessToken"));
    let target = target.filter(|target| !target.is_empty());
    let target = target.ok_or("The Google Cloud credentials file names no service account to act as.")?;
    let source =
        file.get("source_credentials").ok_or("The Google Cloud credentials file has no source_credentials.")?;
    let mut headers = direct(source, now_ms, send)?;
    headers.push(("content-type".to_owned(), "application/json".to_owned()));
    let mut body = Object::new();
    body.insert("delegates", file.get("delegates").cloned().unwrap_or_else(|| Value::Array(Vec::new())));
    body.insert("scope", Value::Array(vec![Value::from(SCOPE)]));
    body.insert("lifetime", Value::from("3600s"));
    // Always at Google: the file can't send the token of its source elsewhere.
    let url =
        format!("https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/{target}:generateAccessToken");
    let body = aiden_json::to_string(&Value::Object(body));
    Ok(with_project(token(send, &url, &headers, &body, "accessToken")?, file))
}

/// `GoogleAuth.getRequestHeaders()`: what lets a request through.
pub fn headers(env: &ProviderEnv, now_ms: f64, send: Exchange<'_>) -> Result<Vec<(String, String)>, String> {
    let path = credentials_file(env);
    let shown = path.display();
    let file = std::fs::read_to_string(&path).map_err(|error| {
        format!("The Google Cloud credentials file {shown} can't be read ({error}). {SIGN_IN}, or name another file.")
    })?;
    let file = aiden_json::parse(&file).map_err(|_| format!("{shown} is not a Google Cloud credentials file."))?;
    if text(&file, "type") == Some("impersonated_service_account") {
        impersonated(&file, now_ms, send)
    } else {
        direct(&file, now_ms, send)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_file(content: &str, reply: (u16, &str)) -> Result<Vec<(String, String)>, String> {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join("key.json"), content).unwrap();
        let stored = aiden_json::json!({ "GOOGLE_APPLICATION_CREDENTIALS": "~/key.json" });
        let env = ProviderEnv::of("google-vertex", stored.as_object(), &|name| {
            (name == "HOME").then(|| home.path().display().to_string())
        });
        headers(&env, 0.0, &|_| Ok(CredentialReply { status: reply.0, body: reply.1.to_owned() }))
    }

    const PERSON: &str = r#"{"type":"authorized_user","client_id":"a","client_secret":"b","refresh_token":"c"}"#;

    #[test]
    fn a_home_folder_in_the_path_of_a_key_file_is_found() {
        let headers = with_file(PERSON, (200, r#"{"access_token":"t"}"#));
        assert_eq!(headers, Ok(vec![("authorization".to_owned(), "Bearer t".to_owned())]));
    }

    #[test]
    fn a_refused_sign_in_says_why_and_what_to_do() {
        let ended =
            with_file(PERSON, (400, r#"{"error":"invalid_grant","error_description":"Token has been revoked"}"#));
        let ended = ended.unwrap_err();
        assert!(ended.contains("invalid_grant: Token has been revoked") && ended.contains("gcloud auth"), "{ended}");
        let other = with_file(PERSON, (503, "busy")).unwrap_err();
        assert!(other.contains("the server answered with status 503"), "{other}");
    }

    #[test]
    fn a_file_that_is_no_sign_in_is_named() {
        let error = with_file(r#"{"type":"external_account"}"#, (200, "{}")).unwrap_err();
        assert_eq!(error, "Google Cloud credentials of the type external_account are not supported.");
        let error = with_file(r#"{"type":"service_account","client_email":"a","private_key":"x"}"#, (200, "{}"));
        assert_eq!(error.unwrap_err(), "The private key of the Google Cloud service account can't be used.");
        assert!(with_file("[", (200, "{}")).unwrap_err().ends_with("key.json is not a Google Cloud credentials file."));
        let missing = headers(&ProviderEnv::default(), 0.0, &|_| Err("not expected".to_owned())).unwrap_err();
        assert!(missing.contains("application_default_credentials.json can't be read"), "{missing}");
    }
}
