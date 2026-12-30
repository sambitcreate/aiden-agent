//! `main/services/mcp-provider-auth-core.ts`: offering a built-in provider's saved API key to one
//! custom connector — only after an explicit, device-local opt-in, only for the exact key that was
//! opted in, and only inside one attended operation.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};
use aiden_mcp::server::{McpServer, validate_mcp_server_metadata};

use crate::cleanup::mcp_credential_connection_snapshot;
use crate::http::{HttpRequest, HttpResponse};
use crate::signal::{AbortReason, AbortSignal};

/// `mcpProviderGrantKey`: the secret id holding the device-local approval.
pub fn mcp_provider_grant_key(server_id: &str) -> String {
    format!("mcp-provider-grant-{}", sha256_hex(server_id.as_bytes()))
}

/// `mcpProviderGrantBinding`: the encrypted, device-local consent marker for this connection.
pub fn mcp_provider_grant_binding(server: &McpServer) -> Result<String, String> {
    validate_mcp_server_metadata(server)?;
    let Some(_) = &server.auth_provider else {
        return Err("Select a provider for this MCP server first.".to_owned());
    };
    let connection =
        sha256_hex(aiden_json::to_string(&mcp_credential_connection_snapshot(server).to_value()).as_bytes());
    let mut object = Object::new();
    object.insert("version".to_owned(), Value::Number(1.0));
    object.insert("connection".to_owned(), Value::from(connection.as_str()));
    Ok(aiden_json::to_string(&Value::Object(object)))
}

/// `MCP_PROVIDER_KEY_SHARING_KEY`.
pub const MCP_PROVIDER_KEY_SHARING_KEY: &str = "mcp-provider-key-sharing";

/// `MAX_SHARING_IDS`.
pub const MAX_SHARING_IDS: usize = 256;

/// `McpProviderKeySharing`: provider id → fingerprint of the exact API key that was opted in.
pub type McpProviderKeySharing = BTreeMap<String, String>;

/// `mcpProviderKeyFingerprint`.
pub fn mcp_provider_key_fingerprint(key: &str) -> String {
    sha256_hex(format!("aiden-mcp-provider-key\0{key}").as_bytes())
}

fn is_fingerprint(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// `parseMcpProviderKeySharing`: unreadable or malformed records share nothing.
pub fn parse_mcp_provider_key_sharing(value: Option<&str>) -> McpProviderKeySharing {
    let Some(value) = value.filter(|value| !value.is_empty()) else { return BTreeMap::new() };
    let Ok(parsed) = aiden_json::parse(value) else { return BTreeMap::new() };
    let Some(object) = parsed.as_object() else { return BTreeMap::new() };
    let mut sharing = BTreeMap::new();
    for (id, fingerprint) in object {
        if sharing.len() >= MAX_SHARING_IDS {
            break;
        }
        let Some(fingerprint) = fingerprint.as_str().filter(|fingerprint| is_fingerprint(fingerprint)) else {
            continue;
        };
        if !id.is_empty() && id.chars().count() <= 200 {
            sharing.insert(id.clone(), fingerprint.to_owned());
        }
    }
    sharing
}

/// `serializeMcpProviderKeySharing`: sorted ids, bounded.
pub fn serialize_mcp_provider_key_sharing(sharing: &McpProviderKeySharing) -> String {
    let mut object = Object::new();
    let mut ids: Vec<&String> = sharing.keys().collect();
    ids.sort();
    for id in ids.into_iter().take(MAX_SHARING_IDS) {
        object.insert(id.clone(), Value::from(sharing[id].as_str()));
    }
    aiden_json::to_string(&Value::Object(object))
}

/// The ChatGPT subscription provider: its sign-in is never an API key.
pub const SUBSCRIPTION_PROVIDER_IDS: [&str; 1] = ["openai-codex"];

/// `McpProviderStoredCredential`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpProviderStoredCredential {
    /// A saved API key (the key may be absent, as for an env-only credential).
    ApiKey(Option<String>),
    /// A sign-in or subscription credential.
    OAuth,
}

/// `McpProviderCredentialSource`.
pub trait McpProviderCredentialSource: Send + Sync {
    /// Whether `provider_id` is a built-in provider.
    fn is_builtin(&self, provider_id: &str) -> bool;

    /// One read of the stored credential: its type and, for an API key, the key.
    fn stored_credential(&self, provider_id: &str) -> Result<Option<McpProviderStoredCredential>, String>;

    /// The fingerprint of the key opted in with "Let custom connectors use this key".
    fn shared_fingerprint(&self, provider_id: &str) -> Result<Option<String>, String>;
}

/// A provider credential that custom connectors may not use, with the refusal line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpProviderKeyRefusedError {
    /// The refusal line.
    pub message: String,
}

impl McpProviderKeyRefusedError {
    /// Refuse with `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl std::fmt::Display for McpProviderKeyRefusedError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for McpProviderKeyRefusedError {}

/// The key a custom connector may use, and its fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpProviderSharedKey {
    /// The key.
    pub key: String,
    /// `mcpProviderKeyFingerprint(key)`.
    pub fingerprint: String,
}

/// `resolveMcpProviderSharedKey`: only a saved API key qualifies, and the exact key must have been
/// opted in. `check_sharing: false` checks only the credential (used when opting in).
pub fn resolve_mcp_provider_shared_key(
    provider_id: &str,
    source: &dyn McpProviderCredentialSource,
    check_sharing: bool,
) -> Result<McpProviderSharedKey, McpProviderKeyRefusedError> {
    if !source.is_builtin(provider_id) || SUBSCRIPTION_PROVIDER_IDS.contains(&provider_id) {
        return Err(McpProviderKeyRefusedError::new(
            "Only a built-in provider’s API key can be shared with a custom connector.",
        ));
    }
    let credential = source.stored_credential(provider_id).map_err(McpProviderKeyRefusedError::new)?;
    if credential == Some(McpProviderStoredCredential::OAuth) {
        return Err(McpProviderKeyRefusedError::new(
            "Sign-in and subscription credentials are never shared with connectors. Use a provider with a saved API key.",
        ));
    }
    let key = match credential {
        Some(McpProviderStoredCredential::ApiKey(Some(key))) => key.trim().to_owned(),
        _ => String::new(),
    };
    if key.is_empty() {
        return Err(McpProviderKeyRefusedError::new("This provider has no saved API key to share."));
    }
    let fingerprint = mcp_provider_key_fingerprint(&key);
    if check_sharing {
        let shared = source.shared_fingerprint(provider_id).map_err(McpProviderKeyRefusedError::new)?;
        if shared.as_deref() != Some(fingerprint.as_str()) {
            return Err(McpProviderKeyRefusedError::new(
                "Turn on “Let custom connectors use this key” for this provider in Settings → Models & Providers → Providers first.",
            ));
        }
    }
    Ok(McpProviderSharedKey { key, fingerprint })
}

/// The attended scope a provider-authenticated MCP operation runs in.
#[derive(Debug, Clone, Default)]
pub struct McpProviderAuthScope {
    /// A trusted renderer owns the workspace.
    pub renderer_owner: bool,
    /// A workspace is selected.
    pub workspace: bool,
    /// The assistant surface.
    pub assistant: bool,
    /// A Bot surface.
    pub bot: bool,
    /// The permission preset.
    pub permission: String,
    /// Where the usage comes from (`chat` unless set).
    pub usage_source: Option<String>,
    /// Where the interaction happens (`desktop` unless set).
    pub interaction_surface: Option<String>,
}

/// `canUseProviderAuthenticatedMcp`: only a foreground desktop chat in a workspace.
pub fn can_use_provider_authenticated_mcp(scope: &McpProviderAuthScope) -> bool {
    scope.renderer_owner
        && scope.workspace
        && scope.permission != "none"
        && !scope.assistant
        && !scope.bot
        && scope.usage_source.as_deref().is_none_or(|source| source == "chat")
        && scope.interaction_surface.as_deref().is_none_or(|surface| surface == "desktop")
}

/// `admitMcpProviderAuthServers`.
pub fn admit_mcp_provider_auth_servers(
    servers: &[McpServer],
    allowed: bool,
    strict: bool,
) -> Result<Vec<McpServer>, String> {
    let unavailable = servers.iter().any(|server| server.auth_provider.is_some());
    if unavailable && !allowed && strict {
        return Err("Provider-authenticated MCP servers need a workspace chat you have open in Aiden Agent.".to_owned());
    }
    Ok(servers.iter().filter(|server| allowed || server.auth_provider.is_none()).cloned().collect())
}

/// The injected parts of one provider-authenticated request.
pub trait McpProviderAuthPorts: Send + Sync {
    /// The device-local approval for this connection.
    fn read_grant(&self) -> Result<Option<String>, String>;

    /// The provider's bearer credential.
    fn resolve_token(&self, provider_id: &str) -> Result<Option<String>, ProviderTokenError>;

    /// Fail when the credential's configuration lease is no longer current.
    fn assert_current(&self) -> Result<(), String>;

    /// The inner transport.
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String>;
}

/// Why a provider token could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderTokenError {
    /// The provider refused to share the credential (the refusal line is shown as is).
    Refused(McpProviderKeyRefusedError),
    /// Anything else; the detail never reaches the caller.
    Unavailable,
}

/// One request through a provider-authenticated connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFetchRequest {
    /// The absolute URL.
    pub url: String,
    /// Existing headers (a stale `Authorization` is replaced).
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Option<Vec<u8>>,
}

/// `createMcpProviderAuthenticatedFetch`: resolve only the bearer credential; model headers, base
/// URL and environment never leave the provider.
#[derive(Debug)]
pub struct McpProviderAuthenticatedFetch {
    server: McpServer,
    binding: String,
    endpoint: String,
    grant_verified: AtomicBool,
}

impl McpProviderAuthenticatedFetch {
    /// Build the fetch for `server`.
    pub fn new(server: &McpServer) -> Result<Self, String> {
        let binding = mcp_provider_grant_binding(server)?;
        let endpoint = url::Url::parse(server.url.as_deref().unwrap_or_default())
            .map_err(|_| "Provider authentication requires an HTTPS MCP URL.".to_owned())?
            .to_string();
        Ok(Self { server: server.clone(), binding, endpoint, grant_verified: AtomicBool::new(false) })
    }

    /// The connection this fetch is bound to.
    pub fn binding(&self) -> &str {
        &self.binding
    }

    fn abort(signal: Option<&AbortSignal>) -> Result<(), String> {
        match signal.and_then(AbortSignal::reason) {
            Some(reason) => Err(reason.message().to_owned()),
            None => Ok(()),
        }
    }

    /// Send one request with the provider's bearer credential.
    pub fn fetch(
        &self,
        ports: &dyn McpProviderAuthPorts,
        request: &ProviderFetchRequest,
        signal: Option<&AbortSignal>,
    ) -> Result<HttpResponse, String> {
        ports.assert_current()?;
        let url = url::Url::parse(&request.url).map_err(|_| "The request URL is invalid.".to_owned())?;
        if url.to_string() != self.endpoint {
            return Err("Provider credentials may only reach the exact approved MCP URL.".to_owned());
        }
        Self::abort(signal)?;
        let verify_grant = !self.grant_verified.load(Ordering::SeqCst);
        if verify_grant {
            let grant = ports.read_grant()?;
            if grant.as_deref() != Some(self.binding.as_str()) {
                return Err(
                    "Approve this provider credential in Settings → Skills & Connectors → Connectors on this device before connecting."
                        .to_owned(),
                );
            }
        }
        ports.assert_current()?;
        let provider_id = self.server.auth_provider.clone().unwrap_or_default();
        let token = match ports.resolve_token(&provider_id) {
            Ok(token) => token,
            Err(ProviderTokenError::Refused(refusal)) => return Err(refusal.message),
            Err(ProviderTokenError::Unavailable) => {
                return Err(
                    "The selected provider credential could not be read. Check it in Settings → Models & Providers → Providers.".to_owned()
                );
            }
        };
        Self::abort(signal)?;
        ports.assert_current()?;
        if verify_grant {
            let grant = ports.read_grant()?;
            if grant.as_deref() != Some(self.binding.as_str()) {
                return Err("MCP provider credential approval was revoked.".to_owned());
            }
            self.grant_verified.store(true, Ordering::SeqCst);
        }
        Self::abort(signal)?;
        ports.assert_current()?;
        let usable = token.as_deref().is_some_and(|token| {
            !token.is_empty()
                && token.chars().count() <= 32_768
                && !token.chars().any(|character| (character as u32) <= 32 || character as u32 == 127)
        });
        if !usable {
            return Err(
                "The selected provider does not have a usable bearer credential. Sign in or choose another provider."
                    .to_owned(),
            );
        }
        let mut headers: Vec<(String, String)> =
            request.headers.iter().filter(|(name, _)| !name.eq_ignore_ascii_case("authorization")).cloned().collect();
        headers.push(("authorization".to_owned(), format!("Bearer {}", token.unwrap_or_default())));
        let http_request = HttpRequest {
            method: crate::http::HttpMethod::Post,
            url: request.url.clone(),
            headers,
            body: request.body.clone(),
            timeout: Duration::from_secs(30),
            max_bytes: crate::http::DEFAULT_MAX_BYTES,
        };
        match ports.send(&http_request) {
            Ok(response) if (200..300).contains(&response.status) => Ok(response),
            Ok(response) => Ok(HttpResponse {
                status: response.status,
                headers: vec![("content-type".to_owned(), "text/plain".to_owned())],
                body: b"The MCP server rejected the authenticated request.".to_vec(),
                truncated: false,
            }),
            Err(_) => {
                Err("The provider-authenticated MCP request failed. Check the server connection and try again."
                    .to_owned())
            }
        }
    }
}

/// `withMcpProviderOperation`: no provider-authenticated connection survives its one
/// discovery/tool operation.
pub struct McpProviderExecutionContext<'a> {
    /// The owner's signal.
    pub signal: &'a AbortSignal,
    /// Whether the owner still wants the operation.
    pub is_current: &'a dyn Fn() -> bool,
    /// Aborted when the owner revokes the operation (a published grant or connection change).
    pub invalidated: Option<&'a AbortSignal>,
    /// The operation's own timeout (kept for API parity; the owner's signal revokes it).
    pub timeout: Duration,
}

/// A live provider operation; every request proves it is still current.
pub struct McpProviderOperation<'a> {
    context: McpProviderExecutionContext<'a>,
    retired: AtomicBool,
}

impl<'a> McpProviderOperation<'a> {
    fn aborted(&self) -> Option<AbortReason> {
        if self.retired.load(Ordering::SeqCst) {
            return Some(AbortReason::Message("The attended MCP operation completed or was retired.".to_owned()));
        }
        if let Some(reason) = self.context.signal.reason() {
            return Some(reason);
        }
        if let Some(reason) = self.context.invalidated.and_then(AbortSignal::reason) {
            return Some(reason);
        }
        None
    }

    /// `assertCurrent`.
    pub fn assert_current(&self) -> Result<(), String> {
        if let Some(reason) = self.aborted() {
            return Err(reason.message().to_owned());
        }
        if !(self.context.is_current)() {
            return Err("This attended MCP operation is no longer active.".to_owned());
        }
        Ok(())
    }

    /// Block until the operation is aborted (polling, 5 ms), for a credential refresh that must
    /// not dispatch once the owner went away.
    pub fn wait_aborted(&self) -> AbortReason {
        loop {
            if let Some(reason) = self.aborted() {
                return reason;
            }
            std::thread::park_timeout(Duration::from_millis(5));
        }
    }
}

/// Run one attended provider operation: connect, use, then revoke and close in every path.
pub fn with_mcp_provider_operation<T, R>(
    context: McpProviderExecutionContext<'_>,
    create: impl FnOnce() -> T,
    connect: impl FnOnce(&T, &McpProviderOperation<'_>) -> Result<(), String>,
    use_client: impl FnOnce(&T, &McpProviderOperation<'_>) -> Result<R, String>,
    close: impl Fn(&T, &McpProviderOperation<'_>),
) -> Result<R, String> {
    let operation = McpProviderOperation {
        context: McpProviderExecutionContext {
            signal: context.signal,
            is_current: context.is_current,
            invalidated: context.invalidated,
            timeout: context.timeout,
        },
        retired: AtomicBool::new(false),
    };
    let client = create();
    let result = (|| {
        operation.assert_current()?;
        connect(&client, &operation)?;
        operation.assert_current()?;
        let value = use_client(&client, &operation)?;
        operation.assert_current()?;
        Ok(value)
    })();
    operation.retired.store(true, Ordering::SeqCst);
    close(&client, &operation);
    result
}

/// A shared store of the opt-in record (the app keeps it in the encrypted secret map).
#[derive(Debug, Default)]
pub struct McpProviderKeySharingStore {
    sharing: Mutex<McpProviderKeySharing>,
}

impl McpProviderKeySharingStore {
    /// A store from a serialized record.
    pub fn from_record(record: Option<&str>) -> Self {
        Self { sharing: Mutex::new(parse_mcp_provider_key_sharing(record)) }
    }

    /// `set`: record or forget one provider's opt-in.
    pub fn set(&self, provider_id: &str, allowed: bool, fingerprint: impl Into<String>) {
        let mut sharing = self.sharing.lock().unwrap_or_else(PoisonError::into_inner);
        if allowed {
            sharing.insert(provider_id.to_owned(), fingerprint.into());
        } else {
            sharing.remove(provider_id);
        }
    }

    /// The record to persist.
    pub fn serialize(&self) -> String {
        serialize_mcp_provider_key_sharing(&self.sharing.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The opted-in fingerprint of one provider.
    pub fn fingerprint(&self, provider_id: &str) -> Option<String> {
        self.sharing.lock().unwrap_or_else(PoisonError::into_inner).get(provider_id).cloned()
    }
}

/// One read of a provider's stored credential.
pub type StoredCredentialReader =
    Arc<dyn Fn(&str) -> Result<Option<McpProviderStoredCredential>, String> + Send + Sync>;

/// The opted-in fingerprint of a provider's key.
pub type SharedFingerprintReader = Arc<dyn Fn(&str) -> Result<Option<String>, String> + Send + Sync>;

/// A `McpProviderCredentialSource` over closures, for the app and its tests.
pub struct ProviderCredentialSource {
    /// Whether a provider is built in.
    pub is_builtin: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// One read of the stored credential.
    pub stored_credential: StoredCredentialReader,
    /// The opted-in fingerprint.
    pub shared_fingerprint: SharedFingerprintReader,
}

impl std::fmt::Debug for ProviderCredentialSource {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ProviderCredentialSource")
    }
}

impl McpProviderCredentialSource for ProviderCredentialSource {
    fn is_builtin(&self, provider_id: &str) -> bool {
        (self.is_builtin)(provider_id)
    }

    fn stored_credential(&self, provider_id: &str) -> Result<Option<McpProviderStoredCredential>, String> {
        (self.stored_credential)(provider_id)
    }

    fn shared_fingerprint(&self, provider_id: &str) -> Result<Option<String>, String> {
        (self.shared_fingerprint)(provider_id)
    }
}
