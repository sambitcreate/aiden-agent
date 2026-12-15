//! `main/services/mcp-credential-cleanup-core.ts`: the connection identity stored credentials are
//! bound to, the cleanup journal a save or removal leaves behind, and whether an observed config
//! transition needs a cleanup.

use std::collections::BTreeMap;

use aiden_fs::sha256::sha256_hex;
use aiden_json::{Object, Value};
use aiden_mcp::exposure::{McpExposure, mcp_server_exposure};
use aiden_mcp::server::{McpServer, McpTransport};

/// A connection identity (`McpCredentialConnectionSnapshot`), in the TS field order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpCredentialConnectionSnapshot {
    /// `id`.
    pub id: String,
    /// `transport`.
    pub transport: String,
    /// `url`.
    pub url: Option<String>,
    /// `command`.
    pub command: Option<String>,
    /// `args`.
    pub args: Option<Vec<String>>,
    /// Hash of the env values.
    pub env_hash: Option<String>,
    /// Hash of the header values.
    pub headers_hash: Option<String>,
    /// `oauth`.
    pub oauth: Option<bool>,
    /// `authServerMetadataUrl`.
    pub auth_server_metadata_url: Option<String>,
    /// `oauthClientId`.
    pub oauth_client_id: Option<String>,
    /// Hash of the client-secret marker.
    pub oauth_client_secret_hash: Option<String>,
    /// `authProvider`.
    pub auth_provider: Option<String>,
    /// `presetId`.
    pub preset_id: Option<String>,
}

static ROOT_COLLATOR: std::sync::LazyLock<Option<icu_collator::CollatorBorrowed<'static>>> =
    std::sync::LazyLock::new(|| {
        icu_collator::CollatorBorrowed::try_new(Default::default(), icu_collator::options::CollatorOptions::default())
            .ok()
    });

fn locale_compare(left: &str, right: &str) -> std::cmp::Ordering {
    match ROOT_COLLATOR.as_ref() {
        Some(collator) => collator.compare(left, right),
        None => left.cmp(right),
    }
}

fn secret_map_hash(values: &BTreeMap<String, String>) -> String {
    let mut entries: Vec<(&String, &String)> = values.iter().collect();
    entries.sort_by(|(left, _), (right, _)| locale_compare(left, right));
    let mut object = Object::new();
    for (key, value) in entries {
        object.insert(key.clone(), Value::from(value.as_str()));
    }
    sha256_hex(aiden_json::to_string(&Value::Object(object)).as_bytes())
}

impl McpCredentialConnectionSnapshot {
    /// The snapshot of `server`, env/header/client-secret hashes included.
    pub fn of(server: &McpServer) -> Self {
        Self {
            id: server.id.clone(),
            transport: server.transport.as_str().to_owned(),
            url: server.url.clone(),
            command: server.command.clone(),
            args: (!server.args.is_empty()).then(|| server.args.clone()),
            env_hash: (!server.env.is_empty()).then(|| secret_map_hash(&server.env)),
            headers_hash: (!server.headers.is_empty()).then(|| secret_map_hash(&server.headers)),
            // `McpServer.oauth` is `undefined` unless set; a parsed record only keeps `true`.
            oauth: server.oauth.then_some(true),
            auth_server_metadata_url: server.auth_server_metadata_url.clone(),
            oauth_client_id: server.oauth_client_id.clone(),
            oauth_client_secret_hash: server.oauth_client_secret.as_ref().map(|secret| sha256_hex(secret.as_bytes())),
            auth_provider: server.auth_provider.clone(),
            preset_id: server.preset_id.clone(),
        }
    }

    /// The identity without env, header or secret hashes: what credentials are bound to.
    #[must_use]
    pub fn identity(&self) -> Self {
        Self { env_hash: None, headers_hash: None, oauth_client_secret_hash: None, ..self.clone() }
    }

    /// The stored shape, in the TS field order (`mcpCredentialConnectionSnapshot`'s spread order).
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("id".to_owned(), Value::from(self.id.as_str()));
        object.insert("transport".to_owned(), Value::from(self.transport.as_str()));
        let text = |object: &mut Object, key: &str, value: &Option<String>| {
            if let Some(value) = value {
                object.insert(key.to_owned(), Value::from(value.as_str()));
            }
        };
        text(&mut object, "url", &self.url);
        text(&mut object, "command", &self.command);
        if let Some(args) = &self.args {
            object.insert("args".to_owned(), Value::Array(args.iter().map(|arg| Value::from(arg.as_str())).collect()));
        }
        text(&mut object, "envHash", &self.env_hash);
        text(&mut object, "headersHash", &self.headers_hash);
        if let Some(oauth) = self.oauth {
            object.insert("oauth".to_owned(), Value::Bool(oauth));
        }
        text(&mut object, "authServerMetadataUrl", &self.auth_server_metadata_url);
        text(&mut object, "oauthClientId", &self.oauth_client_id);
        text(&mut object, "oauthClientSecretHash", &self.oauth_client_secret_hash);
        text(&mut object, "authProvider", &self.auth_provider);
        text(&mut object, "presetId", &self.preset_id);
        Value::Object(object)
    }

    fn text_field(object: &Object, key: &str) -> Result<Option<String>, String> {
        match object.get(key) {
            None => Ok(None),
            Some(value) => value.as_str().map(|text| Some(text.to_owned())).ok_or_else(invalid),
        }
    }

    fn hash_field(object: &Object, key: &str) -> Result<Option<String>, String> {
        match Self::text_field(object, key)? {
            None => Ok(None),
            Some(value) if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) => Ok(Some(value)),
            Some(_) => Err(invalid()),
        }
    }

    /// `parseSnapshot`: strict, bounded, and journal-compatible (hashes and the retired client
    /// name are accepted and dropped).
    pub fn from_value(value: &Value) -> Result<Option<Self>, String> {
        if value.is_null() {
            return Ok(None);
        }
        let Some(object) = value.as_object() else {
            return Err(invalid());
        };
        const ALLOWED: [&str; 14] = [
            "id",
            "transport",
            "url",
            "command",
            "args",
            "envHash",
            "headersHash",
            "oauth",
            "authServerMetadataUrl",
            "oauthClientId",
            "oauthClientSecretHash",
            "oauthClientName",
            "authProvider",
            "presetId",
        ];
        if object.keys().any(|key| !ALLOWED.contains(&key.as_str())) {
            return Err(invalid());
        }
        let id = object.get("id").and_then(Value::as_str).ok_or_else(invalid)?.to_owned();
        let transport = object.get("transport").and_then(Value::as_str).ok_or_else(invalid)?.to_owned();
        if !matches!(transport.as_str(), "stdio" | "http" | "sse") {
            return Err(invalid());
        }
        let args = match object.get("args") {
            None => None,
            Some(value) => Some(
                value
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .map(|entry| entry.as_str().map(str::to_owned).ok_or_else(invalid))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
        };
        let oauth = match object.get("oauth") {
            None => None,
            Some(value) => Some(value.as_bool().ok_or_else(invalid)?),
        };
        Self::text_field(object, "oauthClientName")?;
        Ok(Some(Self {
            id,
            transport,
            url: Self::text_field(object, "url")?,
            command: Self::text_field(object, "command")?,
            args,
            env_hash: Self::hash_field(object, "envHash")?,
            headers_hash: Self::hash_field(object, "headersHash")?,
            oauth,
            auth_server_metadata_url: Self::text_field(object, "authServerMetadataUrl")?,
            oauth_client_id: Self::text_field(object, "oauthClientId")?,
            oauth_client_secret_hash: Self::hash_field(object, "oauthClientSecretHash")?,
            auth_provider: Self::text_field(object, "authProvider")?,
            preset_id: Self::text_field(object, "presetId")?,
        }))
    }
}

fn invalid() -> String {
    "Invalid pending MCP credential cleanup.".to_owned()
}

/// `McpRuntimeConnectionSnapshot`: every field that affects runtime admission or the tool surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpRuntimeConnectionSnapshot {
    /// The credential identity.
    pub connection: McpCredentialConnectionSnapshot,
    /// `name`.
    pub name: String,
    /// `description`.
    pub description: Option<String>,
    /// `enabled`.
    pub enabled: bool,
    /// `exposure`, present only when non-default.
    pub exposure: Option<String>,
    /// `hiddenTools`, sorted and unique, present only when non-empty.
    pub hidden_tools: Option<Vec<String>>,
}

impl McpRuntimeConnectionSnapshot {
    /// The runtime snapshot of `server`.
    pub fn of(server: &McpServer) -> Self {
        let exposure = mcp_server_exposure(Some(server.exposure));
        let mut hidden_tools: Vec<String> = server.hidden_tools.clone();
        hidden_tools.sort();
        hidden_tools.dedup();
        Self {
            connection: McpCredentialConnectionSnapshot::of(server),
            name: server.name.clone(),
            description: server.description.clone(),
            enabled: server.enabled,
            exposure: (exposure != McpExposure::Auto).then(|| exposure.as_str().to_owned()),
            hidden_tools: (!hidden_tools.is_empty()).then_some(hidden_tools),
        }
    }
}

/// `mcpCredentialConnectionSnapshot`.
pub fn mcp_credential_connection_snapshot(server: &McpServer) -> McpCredentialConnectionSnapshot {
    McpCredentialConnectionSnapshot::of(server)
}

/// `mcpCredentialCleanupSnapshot`: the connection identity stored credentials are bound to.
pub fn mcp_credential_cleanup_snapshot(server: &McpServer) -> McpCredentialConnectionSnapshot {
    McpCredentialConnectionSnapshot::of(server).identity()
}

/// `mcpPresetKeyBinding`: the binding a preset's API key is saved and read against.
pub fn mcp_preset_key_binding(server: &McpServer) -> String {
    aiden_json::to_string(&mcp_credential_cleanup_snapshot(server).to_value())
}

/// `sameMcpCredentialConnection`.
pub fn same_mcp_credential_connection(
    left: Option<&McpCredentialConnectionSnapshot>,
    right: Option<&McpCredentialConnectionSnapshot>,
) -> bool {
    left == right
}

/// `mcpAuthorityConnectionSnapshot`: approvals that outlive a session (Bot grants, schedules).
pub fn mcp_authority_connection_snapshot(server: &McpServer) -> McpCredentialConnectionSnapshot {
    mcp_credential_connection_snapshot(server)
}

/// `mcpRuntimeConnectionSnapshot`.
pub fn mcp_runtime_connection_snapshot(server: &McpServer) -> McpRuntimeConnectionSnapshot {
    McpRuntimeConnectionSnapshot::of(server)
}

/// `sameMcpRuntimeConnection`.
pub fn same_mcp_runtime_connection(
    left: Option<&McpRuntimeConnectionSnapshot>,
    right: Option<&McpRuntimeConnectionSnapshot>,
) -> bool {
    left == right
}

/// `replaceMcpCredentialAfterDisconnect`.
pub fn replace_mcp_credential_after_disconnect<R>(disconnect: impl FnOnce(), replace: impl FnOnce() -> R) -> R {
    disconnect();
    replace()
}

/// `PendingMcpCredentialCleanupV1["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingCleanupKind {
    /// The server was removed.
    Remove,
    /// OAuth sign-in was switched off.
    DisableOAuth,
    /// The connection changed in any other way.
    Replace,
}

impl PendingCleanupKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Remove => "remove",
            Self::DisableOAuth => "disable-oauth",
            Self::Replace => "replace",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "remove" => Some(Self::Remove),
            "disable-oauth" => Some(Self::DisableOAuth),
            "replace" => Some(Self::Replace),
            _ => None,
        }
    }
}

/// `PendingMcpCredentialCleanupV1`.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingMcpCredentialCleanup {
    /// Always `1`.
    pub version: u32,
    /// What kind of change is being cleaned up.
    pub kind: PendingCleanupKind,
    /// The server.
    pub server_id: String,
    /// The identity before the change.
    pub previous: Option<McpCredentialConnectionSnapshot>,
    /// The identity the change targets (`None` for a removal).
    pub target: Option<McpCredentialConnectionSnapshot>,
}

impl PendingMcpCredentialCleanup {
    /// The stored shape.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("version".to_owned(), Value::Number(f64::from(self.version)));
        object.insert("kind".to_owned(), Value::from(self.kind.as_str()));
        object.insert("serverId".to_owned(), Value::from(self.server_id.as_str()));
        object.insert(
            "previous".to_owned(),
            self.previous.as_ref().map_or(Value::Null, McpCredentialConnectionSnapshot::to_value),
        );
        object.insert(
            "target".to_owned(),
            self.target.as_ref().map_or(Value::Null, McpCredentialConnectionSnapshot::to_value),
        );
        Value::Object(object)
    }
}

/// `pendingMcpCredentialCleanupForSave`.
pub fn pending_mcp_credential_cleanup_for_save(
    current: Option<&McpServer>,
    target_server: &McpServer,
) -> Option<PendingMcpCredentialCleanup> {
    let current = current?;
    let previous = mcp_credential_cleanup_snapshot(current);
    let target = mcp_credential_cleanup_snapshot(target_server);
    if previous == target {
        return None;
    }
    Some(PendingMcpCredentialCleanup {
        version: 1,
        kind: if current.oauth && !target_server.oauth {
            PendingCleanupKind::DisableOAuth
        } else {
            PendingCleanupKind::Replace
        },
        server_id: target_server.id.clone(),
        previous: Some(previous),
        target: Some(target),
    })
}

/// `pendingMcpCredentialCleanupForRemove`.
pub fn pending_mcp_credential_cleanup_for_remove(
    current: Option<&McpServer>,
    server_id: &str,
) -> Option<PendingMcpCredentialCleanup> {
    let current = current?;
    Some(PendingMcpCredentialCleanup {
        version: 1,
        kind: PendingCleanupKind::Remove,
        server_id: server_id.to_owned(),
        previous: Some(mcp_credential_cleanup_snapshot(current)),
        target: None,
    })
}

/// `parsePendingMcpCredentialCleanup`.
pub fn parse_pending_mcp_credential_cleanup(value: &Value) -> Result<PendingMcpCredentialCleanup, String> {
    let Some(object) = value.as_object() else { return Err(invalid()) };
    let version = object.get("version").and_then(Value::as_f64).ok_or_else(invalid)?;
    let kind = object.get("kind").and_then(Value::as_str).and_then(PendingCleanupKind::parse).ok_or_else(invalid)?;
    let server_id = object.get("serverId").and_then(Value::as_str).ok_or_else(invalid)?.to_owned();
    if version != 1.0 || server_id.is_empty() || server_id.len() > 256 {
        return Err(invalid());
    }
    let previous = McpCredentialConnectionSnapshot::from_value(object.get("previous").ok_or_else(invalid)?)?
        .map(|snapshot| snapshot.identity());
    let target = McpCredentialConnectionSnapshot::from_value(object.get("target").ok_or_else(invalid)?)?
        .map(|snapshot| snapshot.identity());
    if previous.as_ref().is_none_or(|snapshot| snapshot.id != server_id)
        || target.as_ref().is_some_and(|snapshot| snapshot.id != server_id)
    {
        return Err(invalid());
    }
    Ok(PendingMcpCredentialCleanup { version: 1, kind, server_id, previous, target })
}

/// `McpCredentialCleanupResolution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpCredentialCleanupResolution {
    /// The journal is resolved (always true in TS once called).
    pub resolved: bool,
    /// Clear the stored OAuth session.
    pub clear_oauth: bool,
    /// Clear the preset's API key.
    pub clear_preset_key: bool,
}

/// `mcpCredentialCleanupAfterConfig`: the cleanup a pending journal needs given the config now.
pub fn mcp_credential_cleanup_after_config(
    pending: &PendingMcpCredentialCleanup,
    current: Option<&McpServer>,
) -> McpCredentialCleanupResolution {
    let snapshot = current.map(mcp_credential_cleanup_snapshot);
    if same_mcp_credential_connection(snapshot.as_ref(), pending.previous.as_ref()) {
        return McpCredentialCleanupResolution { resolved: true, clear_oauth: false, clear_preset_key: false };
    }
    let reached_target = same_mcp_credential_connection(snapshot.as_ref(), pending.target.as_ref());
    McpCredentialCleanupResolution {
        resolved: true,
        clear_oauth: true,
        clear_preset_key: pending.kind != PendingCleanupKind::DisableOAuth || !reached_target,
    }
}

/// `externalMcpCredentialCleanupKind`: the cleanup an observed config transition needs, or `None`
/// when no stored credential's identity changed (moving env/header values into the keychain is
/// never a credential change).
pub fn external_mcp_credential_cleanup_kind(
    before: &McpServer,
    after: Option<&McpServer>,
) -> Option<PendingCleanupKind> {
    let previous = mcp_credential_cleanup_snapshot(before);
    let target = after.map(mcp_credential_cleanup_snapshot);
    if same_mcp_credential_connection(Some(&previous), target.as_ref()) {
        return None;
    }
    Some(match after {
        None => PendingCleanupKind::Remove,
        Some(after) if before.oauth && !after.oauth => PendingCleanupKind::DisableOAuth,
        Some(_) => PendingCleanupKind::Replace,
    })
}

/// The transport name a journal may hold, for the tests' `sse` compatibility case.
pub fn journal_transport_name(transport: McpTransport) -> &'static str {
    transport.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_map_hash_sorts_keys_with_locale_compare_order() {
        // In ASCII byte order "B" < "a", whereas JS localeCompare orders "a" < "B".
        let map = BTreeMap::from([("B".to_owned(), "2".to_owned()), ("a".to_owned(), "1".to_owned())]);
        let expected = sha256_hex(br#"{"a":"1","B":"2"}"#);
        assert_eq!(secret_map_hash(&map), expected);
    }
}
