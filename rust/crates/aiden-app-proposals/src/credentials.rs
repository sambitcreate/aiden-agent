//! Credentials smuggled into addresses, submitted secrets, and scrubbing them from every message.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use aiden_core::utf16_len;
use aiden_json::Value;
use base64::Engine as _;
use regex::Regex;
use url::Url;
use zeroize::{Zeroize as _, Zeroizing};

use crate::kinds::wire;

#[allow(clippy::expect_used, reason = "constant pattern, covered by tests")]
static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:sk-[a-zA-Z0-9_-]{12,}|ghp_[a-zA-Z0-9]{20,}|github_pat_[a-zA-Z0-9_]{20,}|glpat-[a-zA-Z0-9_-]{16,}",
        r"|xox[baprs]-[a-zA-Z0-9-]{12,}|eyJ[a-zA-Z0-9_-]{16,}\.[a-zA-Z0-9_-]{16,}|AIza[0-9A-Za-z_-]{20,}",
        r"|AKIA[0-9A-Z]{16})"
    ))
    .expect("token pattern")
});

#[allow(clippy::expect_used, reason = "constant pattern, covered by tests")]
static SECRET_QUERY_PARAM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("(?i)(?:key|token|secret|password|passwd|auth|bearer|apikey|credential|sig|signature)")
        .expect("query parameter pattern")
});

/// A query value this long is treated as a token.
const LONG_QUERY_VALUE: usize = 40;

/// `looksLikeSecretValue`: a known key prefix anywhere in the text.
pub fn looks_like_secret_value(value: &str) -> bool {
    TOKEN.is_match(value)
}

/// What [`inspect_url_for_credentials`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlInspection {
    /// One sentence per finding, for the card.
    pub warnings: Vec<String>,
    /// The address with every finding masked: the only form ever shown.
    pub masked_url: String,
}

impl UrlInspection {
    /// Whether anything looked like a credential.
    pub fn has_credentials(&self) -> bool {
        !self.warnings.is_empty()
    }
}

/// `inspectUrlForCredentials`: embedded logins, secret-looking parameters and known key prefixes.
pub fn inspect_url_for_credentials(raw: &str) -> UrlInspection {
    let mut warnings = Vec::new();
    let Ok(mut url) = Url::parse(raw) else {
        if !looks_like_secret_value(raw) {
            return UrlInspection { warnings, masked_url: raw.to_owned() };
        }
        warnings.push("Address contains a token-like credential.".to_owned());
        return UrlInspection { warnings, masked_url: TOKEN.replace_all(raw, "[redacted]").into_owned() };
    };
    if !url.username().is_empty() || url.password().is_some_and(|password| !password.is_empty()) {
        warnings.push("URL contains embedded username/password credentials.".to_owned());
        // Both setters fail only on an address that cannot carry a login, which has none to mask.
        if !url.username().is_empty() {
            url.set_username("redacted").ok();
        }
        if url.password().is_some() {
            url.set_password(Some("redacted")).ok();
        }
    }
    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    let mut redacted: Vec<&str> = Vec::new();
    for (key, value) in &pairs {
        let suspicious =
            SECRET_QUERY_PARAM.is_match(key) || looks_like_secret_value(value) || utf16_len(value) >= LONG_QUERY_VALUE;
        if suspicious && !redacted.contains(&key.as_str()) {
            warnings.push(format!("Query parameter \"{key}\" looks like an embedded secret or token."));
            redacted.push(key);
        }
    }
    if !redacted.is_empty() {
        // `searchParams.set`: the first of a repeated name keeps its place, the others go.
        let mut written: Vec<&str> = Vec::new();
        let mut query = url.query_pairs_mut();
        query.clear();
        for (key, value) in &pairs {
            if !redacted.contains(&key.as_str()) {
                query.append_pair(key, value);
            } else if !written.contains(&key.as_str()) {
                query.append_pair(key, "redacted");
                written.push(key);
            }
        }
    }
    if url.fragment().is_some_and(looks_like_secret_value) {
        warnings.push("URL fragment contains a token-like credential.".to_owned());
        url.set_fragment(Some("redacted"));
    }
    if looks_like_secret_value(url.path()) {
        warnings.push("URL path contains a token-like credential.".to_owned());
        let path = TOKEN.replace_all(url.path(), "[redacted]").into_owned();
        url.set_path(&path);
    }
    UrlInspection { warnings, masked_url: url.to_string() }
}

/// `isWireSafeProposalSecretKey`: 1–64 plain characters, never a prototype name.
pub fn is_wire_safe_secret_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= wire::MAX_SECRET_KEY_LENGTH
        && !matches!(key, "__proto__" | "constructor" | "prototype")
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// Secret values typed on a card, by field key. Wiped on drop, never printed and never stored.
#[derive(Clone, Default)]
pub struct Secrets(BTreeMap<String, String>);

impl Secrets {
    /// The value typed for `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    /// The trimmed value typed for `key`, when it is not blank.
    pub fn filled(&self, key: &str) -> Option<&str> {
        self.get(key).map(str::trim).filter(|value| !value.is_empty())
    }

    /// Every key and value.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(key, value)| (key.as_str(), value.as_str()))
    }

    /// Whether nothing was typed.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<(String, String)> for Secrets {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Secrets({} hidden)", self.0.len())
    }
}

impl Drop for Secrets {
    fn drop(&mut self) {
        self.0.values_mut().for_each(zeroize::Zeroize::zeroize);
    }
}

/// The secrets of a submitted decision, inside [`wire`]'s bounds.
pub fn parse_secrets(value: &Value) -> Result<Secrets, String> {
    let object = value.as_object().ok_or("Invalid proposal secrets payload.")?;
    if object.len() > wire::MAX_SECRET_FIELDS {
        return Err("Too many secret fields submitted.".to_owned());
    }
    let mut total = 0;
    let mut secrets = Secrets::default();
    for (key, value) in object {
        if !is_wire_safe_secret_key(key) {
            return Err(format!("Invalid secret field key \"{key}\"."));
        }
        let value = value.as_str().ok_or_else(|| format!("Invalid secret field value for \"{key}\"."))?;
        let length = utf16_len(value);
        if length > wire::MAX_SECRET_VALUE_CHARS {
            return Err(format!("Secret value for \"{key}\" is too large."));
        }
        total += length;
        if total > wire::MAX_TOTAL_SECRET_CHARS {
            return Err("Submitted secret payload is too large.".to_owned());
        }
        secrets.0.insert(key.clone(), value.to_owned());
    }
    Ok(secrets)
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')')
        {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `scrubSecretValues`: replaces every submitted value (raw, trimmed, URI-encoded, JSON-escaped
/// and base64) with `[redacted]`, the longest first.
pub fn scrub_secret_values(text: &str, secrets: &Secrets) -> String {
    const MIN_CHARS: usize = 4;
    const MIN_BASE64_CHARS: usize = 6;
    let mut variants: Zeroizing<Vec<String>> = Zeroizing::new(Vec::new());
    for (_, raw) in secrets.iter() {
        if utf16_len(raw) < MIN_CHARS {
            continue;
        }
        variants.push(raw.to_owned());
        let trimmed = raw.trim();
        if utf16_len(trimmed) < MIN_CHARS {
            continue;
        }
        variants.push(trimmed.to_owned());
        variants.push(encode_uri_component(trimmed));
        let mut quoted = aiden_json::to_string(&Value::from(trimmed));
        variants.push(quoted.trim_start_matches('"').to_owned());
        if let Some(last) = variants.last_mut() {
            // Only the closing quote: the value itself may end with an escaped one.
            last.pop();
        }
        quoted.zeroize();
        let encoded = base64::engine::general_purpose::STANDARD.encode(trimmed);
        if encoded.len() >= MIN_BASE64_CHARS {
            variants.push(encoded);
        }
    }
    variants.sort_by_key(|variant| std::cmp::Reverse(utf16_len(variant)));
    let mut out = text.to_owned();
    for needle in variants.iter() {
        if out.contains(needle.as_str()) {
            out = out.replace(needle.as_str(), "[redacted]");
        }
    }
    out
}
