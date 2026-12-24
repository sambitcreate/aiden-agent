//! Subagent MCP credential boundary, non-secret revision hashing, and output redaction
//! (1:1 port of `main/services/subagents/subagent-mcp-credential-core.ts`).

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value};
use aiden_mcp::credentials::mcp_preset_key_binding;
use aiden_mcp::presets::assert_mcp_preset_server;
use aiden_mcp::secret_groups::{extract_endpoint_secrets, extract_header_secrets, oauth_token_entries};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_shared::redaction::SecretForms;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use tokio_util::sync::CancellationToken;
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

/// `subagentMcpEndpointCredentials`.
pub fn subagent_mcp_endpoint_credentials(url: Option<&str>) -> Result<Vec<String>, String> {
    url.filter(|url| !url.is_empty())
        .map_or(Ok(Vec::new()), extract_endpoint_secrets)
        .map_err(|error| format!("Invalid MCP endpoint URL: {error}"))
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
    let mut values = extract_header_secrets(&input.configured_headers);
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
    unique_raw_secrets(values)
}

fn redactor_for_raw_secrets(raw: &[String]) -> SubagentMcpCredentialRedactor {
    let secrets = SecretForms::new(raw.iter().map(String::as_str), 1);
    Arc::new(move |text: &str| secrets.redact(text, REDACTION))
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
