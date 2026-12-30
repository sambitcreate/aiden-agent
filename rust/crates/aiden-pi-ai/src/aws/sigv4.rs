//! AWS Signature Version 4 (`@smithy/signature-v4`) for requests without a query.

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use super::credentials::Credentials;
use crate::credential_http::{encode_uri, hex, utc};

const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// `ALWAYS_UNSIGNABLE_HEADERS`: what a proxy may change, or adds.
const UNSIGNED_HEADERS: [&str; 15] = [
    "authorization",
    "cache-control",
    "connection",
    "expect",
    "from",
    "keep-alive",
    "max-forwards",
    "pragma",
    "referer",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "x-amzn-trace-id",
];

/// What a request is signed for.
pub struct Scope<'a> {
    pub region: &'a str,
    pub service: &'a str,
    /// The time of the request in milliseconds.
    pub now_ms: f64,
}

/// A request to sign. `path` is as it is sent, with its escapes.
pub struct Unsigned<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub path: &'a str,
    pub headers: &'a [(String, String)],
    pub body: &'a str,
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    // HMAC takes a key of any length.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(key) else { return Vec::new() };
    mac.update(data.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

fn signable(name: &str) -> bool {
    !UNSIGNED_HEADERS.contains(&name) && !name.starts_with("proxy-") && !name.starts_with("sec-")
}

/// The headers that sign `request`, to add to its own.
pub fn sign(request: &Unsigned<'_>, credentials: &Credentials, scope: &Scope<'_>) -> Vec<(String, String)> {
    let at = utc(scope.now_ms);
    let day = format!("{:04}{:02}{:02}", at.year(), u8::from(at.month()), at.day());
    let moment = format!("{day}T{:02}{:02}{:02}Z", at.hour(), at.minute(), at.second());
    let payload_hash = hex(&Sha256::digest(request.body.as_bytes()));
    let mut added =
        vec![("x-amz-date".to_owned(), moment.clone()), ("x-amz-content-sha256".to_owned(), payload_hash.clone())];
    if let Some(token) = &credentials.session_token {
        added.push(("x-amz-security-token".to_owned(), token.clone()));
    }

    let mut signed: Vec<(String, String)> = request
        .headers
        .iter()
        .chain(&added)
        .map(|(name, value)| (name.to_ascii_lowercase(), value.split_whitespace().collect::<Vec<_>>().join(" ")))
        .chain([("host".to_owned(), request.host.to_owned())])
        .filter(|(name, _)| signable(name))
        .collect();
    signed.sort();
    let names = signed.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(";");
    let lines: String = signed.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();
    // The path is escaped once more, all but its slashes.
    let path = encode_uri(request.path).replace("%2F", "/");
    let canonical = format!("{}\n{path}\n\n{lines}\n{names}\n{payload_hash}", request.method);

    let credential_scope = format!("{day}/{}/{}/aws4_request", scope.region, scope.service);
    let digest = hex(&Sha256::digest(canonical.as_bytes()));
    let to_sign = format!("{ALGORITHM}\n{moment}\n{credential_scope}\n{digest}");
    let secret = format!("AWS4{}", credentials.secret_access_key);
    let key = [&day, scope.region, scope.service, "aws4_request"]
        .into_iter()
        .fold(secret.into_bytes(), |key, part| hmac(&key, part));
    let signature = hex(&hmac(&key, &to_sign));
    let access_key = &credentials.access_key_id;
    let authorization =
        format!("{ALGORITHM} Credential={access_key}/{credential_scope}, SignedHeaders={names}, Signature={signature}");
    added.push(("authorization".to_owned(), authorization));
    added
}
