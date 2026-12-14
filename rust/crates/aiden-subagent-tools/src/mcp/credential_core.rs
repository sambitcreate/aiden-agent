//! Subagent MCP credential boundary, non-secret revision hashing, and output redaction
//! (1:1 port of `main/services/subagents/subagent-mcp-credential-core.ts`).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_mcp::credentials::mcp_preset_key_binding;
use aiden_mcp::presets::assert_mcp_preset_server;
use aiden_mcp::server::{McpServer, McpTransport};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, KeyInit, Mac};
use regex::Regex;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

const REDACTION: &str = "[REDACTED MCP CREDENTIAL]";
const MIN_REDACTABLE_CREDENTIAL_CHARS: usize = 4;
pub const MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS: usize = 128;

pub type SubagentMcpCredentialRedactor = Arc<dyn Fn(&str) -> String + Send + Sync>;

#[derive(Clone)]
pub struct SubagentMcpCredentialBoundary {
    /// Process-private, non-secret identity; changes when credential/account material changes.
    pub revision: String,
    redact_fn: SubagentMcpCredentialRedactor,
}

impl std::fmt::Debug for SubagentMcpCredentialBoundary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentMcpCredentialBoundary").field("revision", &self.revision).finish()
    }
}

impl SubagentMcpCredentialBoundary {
    /// TS's `{ revision, redactText }` boundary object, for hosts that resolve credentials
    /// themselves (and `resolveCredentialBoundary` dependencies).
    pub fn from_parts(revision: impl Into<String>, redact_text: SubagentMcpCredentialRedactor) -> Self {
        Self { revision: revision.into(), redact_fn: redact_text }
    }

    pub fn redact_text(&self, text: &str) -> String {
        (self.redact_fn)(text)
    }

    pub fn redactor(&self) -> SubagentMcpCredentialRedactor {
        Arc::clone(&self.redact_fn)
    }
}

#[derive(Debug, Clone, Default)]
pub struct McpOAuthClientInfo {
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct McpOAuthSessionSnapshot {
    pub authorization_binding: Option<String>,
    pub code_verifier: Option<String>,
    pub client_information: Option<McpOAuthClientInfo>,
    pub tokens: Option<Object>,
}

#[derive(Debug, Clone)]
pub struct CreateSubagentMcpCredentialBoundaryInput {
    pub revision_key: Vec<u8>,
    pub configured_headers: BTreeMap<String, String>,
    pub endpoint_credentials: Vec<String>,
    pub preset_api_key: Option<String>,
    pub oauth_client_secret: Option<String>,
    pub oauth_session: Option<McpOAuthSessionSnapshot>,
    pub oauth_generation: Option<u64>,
}

fn is_public_query_param(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "api-version" | "format" | "lang" | "locale" | "version")
}

fn is_public_protocol_header(name: &str) -> bool {
    matches!(name.to_ascii_lowercase().as_str(), "accept" | "accept-language" | "content-type" | "user-agent")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// JS `encodeURIComponent` equivalent (UTF-8 percent-encoding leaving `A-Za-z0-9-_.!~*'()`).
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// WHATWG `URLSearchParams` `application/x-www-form-urlencoded` serializer.
fn encode_query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || matches!(b, b'*' | b'-' | b'.' | b'_') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// `subagentMcpEndpointCredentials`.
pub fn subagent_mcp_endpoint_credentials(url: Option<&str>) -> Result<Vec<String>, String> {
    let Some(raw_url) = url.filter(|s| !s.is_empty()) else {
        return Ok(Vec::new());
    };
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid MCP endpoint URL: {e}"))?;
    let mut values = Vec::new();
    if !parsed.username().is_empty() {
        values.push(percent_decode(parsed.username()));
    }
    if let Some(pw) = parsed.password().filter(|s| !s.is_empty()) {
        values.push(percent_decode(pw));
    }
    for (name, value) in parsed.query_pairs() {
        if !is_public_query_param(&name) && !value.is_empty() {
            values.push(value.into_owned());
        }
    }
    Ok(values)
}

fn frame(mac: &mut HmacSha256, label: &str, value: Option<&str>) {
    let text = value.unwrap_or("");
    let header = format!("{}:{}:{}:", label.len(), label, text.len());
    mac.update(header.as_bytes());
    mac.update(text.as_bytes());
    mac.update(b";");
}

fn oauth_revision_fields(session: Option<&McpOAuthSessionSnapshot>) -> Vec<(&'static str, String)> {
    let Some(sess) = session else {
        return Vec::new();
    };
    let mut fields = Vec::new();
    if let Some(ref b) = sess.authorization_binding {
        fields.push(("binding", b.clone()));
    }
    if let Some(cid) = sess.client_information.as_ref().and_then(|c| c.client_id.clone()) {
        fields.push(("client_id", cid));
    }
    if let Some(ref tokens) = sess.tokens {
        if let Some(tt) = tokens.get("token_type").and_then(Value::as_str) {
            fields.push(("token_type", tt.to_owned()));
        }
        if let Some(scope) = tokens.get("scope").and_then(Value::as_str) {
            fields.push(("scope", scope.to_owned()));
        }
    }
    fields
}

fn is_token_or_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower.ends_with("token") || lower.ends_with("secret")
}

fn oauth_token_entries(tokens: &Object) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = tokens
        .iter()
        .filter_map(
            |(k, v)| {
                if is_token_or_secret_key(k) { v.as_str().map(|s| (k.clone(), s.to_owned())) } else { None }
            },
        )
        .collect();
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    entries
}

fn extract_auth_scheme_credential(value: &str) -> Option<String> {
    let trimmed = value;
    let space_idx = trimmed.find(char::is_whitespace)?;
    let scheme = &trimmed[..space_idx];
    if !matches!(scheme.to_ascii_lowercase().as_str(), "basic" | "bearer" | "token") {
        return None;
    }
    let rest = trimmed[space_idx..].trim_start();
    if rest.is_empty() { None } else { Some(rest.to_owned()) }
}

fn unique_raw_secrets(values: Vec<String>) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let mut raw = Vec::new();
    for v in values {
        if v.is_empty() {
            continue;
        }
        if v.encode_utf16().count() < MIN_REDACTABLE_CREDENTIAL_CHARS {
            return Err("MCP credential is too short for safe output filtering.".to_owned());
        }
        if seen.insert(v.clone()) {
            raw.push(v);
        }
    }
    Ok(raw)
}

fn raw_secret_values(input: &CreateSubagentMcpCredentialBoundaryInput) -> Result<Vec<String>, String> {
    let mut values = Vec::new();
    let mut header_values = Vec::new();
    for (name, val) in &input.configured_headers {
        if !is_public_protocol_header(name) {
            header_values.push(val.clone());
            values.push(val.clone());
        }
    }
    values.extend(input.endpoint_credentials.iter().cloned());
    if let Some(ref k) = input.preset_api_key {
        values.push(k.clone());
    }
    if let Some(ref s) = input.oauth_client_secret {
        values.push(s.clone());
    }
    if let Some(ref sess) = input.oauth_session {
        if let Some(ref cv) = sess.code_verifier {
            values.push(cv.clone());
        }
        if let Some(cs) = sess.client_information.as_ref().and_then(|c| c.client_secret.clone()) {
            values.push(cs);
        }
        if let Some(ref tokens) = sess.tokens {
            for (_, v) in oauth_token_entries(tokens) {
                values.push(v);
            }
        }
    }
    for hv in header_values {
        if let Some(cred) = extract_auth_scheme_credential(&hv) {
            values.push(cred);
        }
    }
    unique_raw_secrets(values)
}

fn secret_forms(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut forms = Vec::new();
    for value in raw {
        let uri_enc = encode_uri_component(value);
        let query_enc = encode_query_value(value);
        let json_str = serde_json::to_string(value).unwrap_or_default();
        let json_inner = json_str.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or("");
        let b64 = BASE64.encode(value.as_bytes());
        let b64_url = b64.replace('+', "-").replace('/', "_").trim_end_matches('=').to_owned();
        for candidate in [value.clone(), uri_enc, query_enc, json_inner.to_owned(), b64, b64_url] {
            if !candidate.is_empty() && seen.insert(candidate.clone()) {
                forms.push(candidate);
            }
        }
    }
    forms.sort_by(|a, b| b.encode_utf16().count().cmp(&a.encode_utf16().count()).then_with(|| a.cmp(b)));
    forms
}

fn percent_encoded_pattern(value: &str) -> Option<Regex> {
    let chars: Vec<char> = value.chars().collect();
    let mut source = String::new();
    let mut contains_escape = false;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%'
            && i + 2 < chars.len()
            && chars[i + 1].is_ascii_hexdigit()
            && chars[i + 2].is_ascii_hexdigit()
        {
            contains_escape = true;
            source.push('%');
            for &c in &[chars[i + 1], chars[i + 2]] {
                if c.is_ascii_alphabetic() {
                    source.push('[');
                    source.push(c.to_ascii_lowercase());
                    source.push(c.to_ascii_uppercase());
                    source.push(']');
                } else {
                    source.push(c);
                }
            }
            i += 3;
        } else {
            source.push_str(&regex::escape(&chars[i].to_string()));
            i += 1;
        }
    }
    if contains_escape { Regex::new(&source).ok() } else { None }
}

fn redactor_for_raw_secrets(raw: &[String]) -> SubagentMcpCredentialRedactor {
    let secrets = secret_forms(raw);
    let mut seen_pct = HashSet::new();
    let mut pct_patterns = Vec::new();
    for s in &secrets {
        if s.contains('%')
            && seen_pct.insert(s.clone())
            && let Some(re) = percent_encoded_pattern(s)
        {
            pct_patterns.push(re);
        }
    }
    Arc::new(move |text: &str| {
        let mut redacted = text.to_owned();
        for secret in &secrets {
            if redacted.contains(secret.as_str()) {
                redacted = redacted.replace(secret.as_str(), REDACTION);
            }
        }
        for pat in &pct_patterns {
            redacted = pat.replace_all(&redacted, REDACTION).into_owned();
        }
        redacted
    })
}

/// `createSubagentMcpOAuthTokenRedactor`.
pub fn create_subagent_mcp_oauth_token_redactor(tokens: &Object) -> Result<SubagentMcpCredentialRedactor, String> {
    let vals: Vec<String> = oauth_token_entries(tokens).into_iter().map(|(_, v)| v).collect();
    let raw = unique_raw_secrets(vals)?;
    Ok(redactor_for_raw_secrets(&raw))
}

pub type OAuthTokenObserverFn = Arc<dyn Fn(&Object) -> Result<(), String> + Send + Sync>;

/// `createSubagentMcpOAuthTokenObserver`.
pub fn create_subagent_mcp_oauth_token_observer<F>(register: F) -> OAuthTokenObserverFn
where
    F: Fn(SubagentMcpCredentialRedactor) -> Result<(), String> + Send + Sync + 'static,
{
    let mut key = [0u8; 32];
    let u1 = *Uuid::new_v4().as_bytes();
    let u2 = *Uuid::new_v4().as_bytes();
    key[..16].copy_from_slice(&u1);
    key[16..].copy_from_slice(&u2);
    let observed = Arc::new(Mutex::new(HashSet::<String>::new()));
    let register = Arc::new(register);
    Arc::new(move |tokens: &Object| {
        let entries = oauth_token_entries(tokens);
        let mut mac = HmacSha256::new_from_slice(&key).map_err(|_| "HMAC error".to_owned())?;
        mac.update(b"aiden-subagent-mcp-observed-oauth-v1\0");
        for (name, val) in &entries {
            frame(&mut mac, name, Some(val.as_str()));
        }
        let fingerprint: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
        {
            let guard = observed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.contains(&fingerprint) {
                return Ok(());
            }
            if guard.len() >= MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS {
                return Err("MCP OAuth credential observation limit exceeded.".to_owned());
            }
        }
        let redactor = create_subagent_mcp_oauth_token_redactor(tokens)?;
        register(redactor)?;
        observed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(fingerprint);
        Ok(())
    })
}

/// `createSubagentMcpCredentialBoundary`.
pub fn create_subagent_mcp_credential_boundary(
    input: &CreateSubagentMcpCredentialBoundaryInput,
) -> Result<SubagentMcpCredentialBoundary, String> {
    if input.revision_key.len() < 32 {
        return Err("MCP credential revision key is invalid.".to_owned());
    }
    let mut mac = HmacSha256::new_from_slice(&input.revision_key)
        .map_err(|_| "MCP credential revision key is invalid.".to_owned())?;
    mac.update(b"aiden-subagent-mcp-credential-v1\0");

    let mut headers: Vec<(&String, &String)> = input.configured_headers.iter().collect();
    headers.sort_by_key(|(a, _)| *a);
    for (name, value) in headers {
        frame(&mut mac, &format!("header.{}", name.to_ascii_lowercase()), Some(value.as_str()));
    }
    let mut endpoint_creds = input.endpoint_credentials.clone();
    endpoint_creds.sort();
    for (idx, value) in endpoint_creds.iter().enumerate() {
        frame(&mut mac, &format!("endpoint_credential.{idx}"), Some(value.as_str()));
    }
    frame(&mut mac, "preset_api_key", input.preset_api_key.as_deref());
    if let Some(ref secret) = input.oauth_client_secret {
        frame(&mut mac, "oauth_client_secret", Some(secret.as_str()));
    }
    let gen_str = input.oauth_generation.map(|g| g.to_string());
    frame(&mut mac, "oauth_generation", gen_str.as_deref());
    for (label, value) in oauth_revision_fields(input.oauth_session.as_ref()) {
        frame(&mut mac, label, Some(value.as_str()));
    }

    let revision: String = mac.finalize().into_bytes().iter().map(|b| format!("{b:02x}")).collect();
    if revision.len() != 64 || !revision.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err("MCP credential revision is invalid.".to_owned());
    }
    let raw = raw_secret_values(input)?;
    let redact_fn = redactor_for_raw_secrets(&raw);
    Ok(SubagentMcpCredentialBoundary { revision, redact_fn })
}

pub type ResolveFieldSecretsFn =
    Arc<dyn Fn(&McpServer) -> Pin<Box<dyn Future<Output = Result<McpServer, String>> + Send>> + Send + Sync>;
pub type PresetKeyFn = Arc<
    dyn Fn(&McpServer, String) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>> + Send + Sync,
>;
pub type OAuthSessionFn = Arc<
    dyn Fn(&McpServer) -> Pin<Box<dyn Future<Output = Result<McpOAuthSessionSnapshot, String>> + Send>> + Send + Sync,
>;
pub type OAuthGenerationFn = Arc<dyn Fn(&str) -> u64 + Send + Sync>;

/// Injected credential storage boundary for `resolve_subagent_mcp_credential_boundary`
/// (`main/services/subagents/subagent-mcp-credential-resolve.ts`).
pub struct SubagentMcpCredentialSources {
    pub revision_key: Vec<u8>,
    pub resolve_field_secrets: ResolveFieldSecretsFn,
    pub preset_key: PresetKeyFn,
    pub oauth_session: OAuthSessionFn,
    pub oauth_generation: OAuthGenerationFn,
}

/// `resolveSubagentMcpCredentialBoundary`: resolves stored field secrets, preset API keys, and
/// OAuth session state for a configured remote MCP server into a redacted credential boundary.
pub async fn resolve_subagent_mcp_credential_boundary(
    server: &McpServer,
    signal: &CancellationToken,
    sources: &SubagentMcpCredentialSources,
) -> Result<SubagentMcpCredentialBoundary, String> {
    if signal.is_cancelled() {
        return Err("MCP read cancelled.".to_owned());
    }
    if server.auth_provider.is_some() {
        return Err("Provider-authenticated MCP is unavailable to child agents.".to_owned());
    }
    if server.transport == McpTransport::Stdio {
        return Err("Subagent MCP requires an isolated remote transport.".to_owned());
    }
    let preset = assert_mcp_preset_server(server, &aiden_mcp::presets::McpPresetHost::current())?;
    let preset_api_key = if preset.is_some_and(|p| matches!(p.auth, aiden_mcp::catalog::McpPresetAuth::ApiKey { .. })) {
        let binding = mcp_preset_key_binding(server);
        let key = (sources.preset_key)(server, binding).await?;
        if signal.is_cancelled() {
            return Err("MCP read cancelled.".to_owned());
        }
        key
    } else {
        None
    };
    let oauth_session = if server.oauth {
        let session = (sources.oauth_session)(server).await?;
        if signal.is_cancelled() {
            return Err("MCP read cancelled.".to_owned());
        }
        Some(session)
    } else {
        None
    };
    let resolved = (sources.resolve_field_secrets)(server).await?;
    if signal.is_cancelled() {
        return Err("MCP read cancelled.".to_owned());
    }
    let endpoint_credentials = subagent_mcp_endpoint_credentials(server.url.as_deref())?;
    let oauth_generation = if server.oauth { Some((sources.oauth_generation)(&server.id)) } else { None };
    create_subagent_mcp_credential_boundary(&CreateSubagentMcpCredentialBoundaryInput {
        revision_key: sources.revision_key.clone(),
        configured_headers: resolved.headers,
        endpoint_credentials,
        preset_api_key,
        oauth_client_secret: resolved.oauth_client_secret,
        oauth_session,
        oauth_generation,
    })
}
