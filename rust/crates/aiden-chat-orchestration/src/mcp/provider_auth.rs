//! `main/services/mcp-provider-auth.ts`: the app-side glue over
//! [`aiden_mcp_oauth::provider_auth`] — the device-local opt-in record
//! (`MCP_PROVIDER_KEY_SHARING_KEY`), the per-connector consent grant, and the bearer token of a
//! provider-authenticated connection.
//!
//! Only a built-in provider's saved API key qualifies, and only the exact key that was opted in:
//! both are checked on every request, so a replaced key, a switch to a sign-in, a logout or the
//! opt-in turned off stops the connector at once. Nothing here logs or returns the key except to
//! the connection that was granted it.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_mcp::rpc::McpError;
use aiden_mcp::server::McpServer;
use aiden_mcp_oauth::provider_auth::{
    MCP_PROVIDER_KEY_SHARING_KEY, McpProviderCredentialSource, McpProviderStoredCredential, mcp_provider_grant_binding,
    mcp_provider_grant_key, parse_mcp_provider_key_sharing, resolve_mcp_provider_shared_key,
    serialize_mcp_provider_key_sharing,
};

use super::controls::McpSecretStore;

/// The wizard's `<input>` limit for the opt-in record (`secrets.setInternalKey(..., 32_768)`).
const SHARING_RECORD_MAX_CHARS: usize = 32_768;

/// The grant's limit (`secrets.setInternalKey(mcpProviderGrantKey(...), binding, 1024)`).
const GRANT_MAX_CHARS: usize = 1_024;

/// `mcpProviderKeySharingIds`, `hasMcpProviderAuthGrant`, `setMcpProviderAuthGrant`,
/// `setMcpProviderKeySharing` and `mcpProviderAuthenticatedFetch`'s credential reads.
pub struct McpProviderAuthService {
    store: Arc<dyn McpSecretStore>,
    source: Arc<dyn McpProviderCredentialSource>,
    /// `sharingWrites`: one write at a time, every caller waiting for the previous one.
    writes: Mutex<()>,
}

impl std::fmt::Debug for McpProviderAuthService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("McpProviderAuthService")
    }
}

impl McpProviderAuthService {
    /// The service over the encrypted secret store and one credential source.
    pub fn new(store: Arc<dyn McpSecretStore>, source: Arc<dyn McpProviderCredentialSource>) -> Self {
        Self { store, source, writes: Mutex::new(()) }
    }

    /// `readKeySharing`: unreadable or malformed records share nothing.
    pub fn read_sharing(&self) -> Result<aiden_mcp_oauth::provider_auth::McpProviderKeySharing, String> {
        let record = self.store.get_strict(MCP_PROVIDER_KEY_SHARING_KEY)?;
        Ok(parse_mcp_provider_key_sharing(record.as_deref()))
    }

    /// `mcpProviderKeySharingIds`: providers whose current saved API key is the one opted in.
    pub fn shared_ids(&self) -> Result<BTreeSet<String>, String> {
        let sharing = self.read_sharing()?;
        let mut ids = BTreeSet::new();
        for provider_id in sharing.keys() {
            if resolve_mcp_provider_shared_key(provider_id, self.source.as_ref(), true).is_ok() {
                ids.insert(provider_id.clone());
            }
        }
        Ok(ids)
    }

    /// The opt-in state for one provider, as `providers:list` reports `connectorKeySharing`.
    pub fn is_shared(&self, provider_id: &str) -> bool {
        resolve_mcp_provider_shared_key(provider_id, self.source.as_ref(), true).is_ok()
    }

    /// `setMcpProviderKeySharing`: records the fingerprint of the provider's current saved API key;
    /// only that key is ever shared. Turning it off forgets the provider.
    pub fn set_sharing(&self, provider_id: &str, allowed: bool) -> Result<(), String> {
        let _guard = self.writes.lock().unwrap_or_else(PoisonError::into_inner);
        let fingerprint = if allowed {
            Some(
                resolve_mcp_provider_shared_key(provider_id, self.source.as_ref(), false)
                    .map_err(|error| error.message)?
                    .fingerprint,
            )
        } else {
            None
        };
        let mut sharing = self.read_sharing()?;
        match fingerprint {
            Some(fingerprint) => {
                sharing.insert(provider_id.to_owned(), fingerprint);
            }
            None => {
                if sharing.remove(provider_id).is_none() {
                    return Ok(());
                }
            }
        }
        self.store.set_internal(
            MCP_PROVIDER_KEY_SHARING_KEY,
            &serialize_mcp_provider_key_sharing(&sharing),
            SHARING_RECORD_MAX_CHARS,
        )
    }

    /// `hasMcpProviderAuthGrant`: the exact connection this device approved.
    pub fn has_grant(&self, server: &McpServer) -> Result<bool, String> {
        if server.auth_provider.is_none() {
            return Ok(false);
        }
        let binding = mcp_provider_grant_binding(server)?;
        Ok(self.store.get_strict(&mcp_provider_grant_key(&server.id))?.as_deref() == Some(binding.as_str()))
    }

    /// `setMcpProviderAuthGrant`: called only by the explicit consent action. Allowing proves the
    /// provider key is shareable first; the grant is storage for that exact connection.
    pub fn set_grant(&self, server: &McpServer, allowed: bool) -> Result<(), String> {
        let binding = mcp_provider_grant_binding(server)?;
        let key = mcp_provider_grant_key(&server.id);
        if !allowed {
            return self.store.delete(&key, &|| true);
        }
        let provider_id = server.auth_provider.as_deref().unwrap_or_default();
        resolve_mcp_provider_shared_key(provider_id, self.source.as_ref(), true).map_err(|error| error.message)?;
        self.store.set_internal(&key, &binding, GRANT_MAX_CHARS)
    }

    /// `readGrant`: the stored grant (the transport binds it to the connection it was built for).
    pub fn grant(&self, server_id: &str) -> Result<Option<String>, String> {
        self.store.get_strict(&mcp_provider_grant_key(server_id))
    }

    /// `resolveToken`: the shared key, from one read of the stored credential.
    pub fn resolve_token(&self, provider_id: &str) -> Result<Option<String>, ProviderTokenRefusal> {
        match resolve_mcp_provider_shared_key(provider_id, self.source.as_ref(), true) {
            Ok(shared) => Ok(Some(shared.key)),
            Err(refusal) => {
                // A refusal line is shown as is; a store that cannot be read is only ever reported
                // as unavailable, so a decryption or filesystem detail never reaches the caller.
                match self.source.stored_credential(provider_id) {
                    Err(_) => Err(ProviderTokenRefusal::Unavailable),
                    Ok(_) => Err(ProviderTokenRefusal::Refused(refusal.message)),
                }
            }
        }
    }

    /// One read of a provider's stored credential, as the credential source defines it.
    pub fn stored_credential(&self, provider_id: &str) -> Result<Option<McpProviderStoredCredential>, String> {
        self.source.stored_credential(provider_id)
    }
}

/// `resolveToken`'s two failure shapes: a refusal line the caller shows, or an unreadable store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderTokenRefusal {
    /// A provider credential that may not be shared (the line is shown as is).
    Refused(String),
    /// Anything else; the detail never reaches the caller.
    Unavailable,
}

/// `mcpProviderAuthenticatedFetch`: the provider's bearer token for one request of a granted
/// connection. Everything else about the request (URL, headers beyond `Authorization`, body) is
/// the connection's own.
pub struct ProviderAuthHeader {
    service: Arc<McpProviderAuthService>,
    server: McpServer,
    binding: String,
    is_current: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl std::fmt::Debug for ProviderAuthHeader {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ProviderAuthHeader").field("server", &self.server.id).finish_non_exhaustive()
    }
}

impl ProviderAuthHeader {
    /// The header for `server`; fails when the connection has no provider or the approval cannot be
    /// derived.
    pub fn new(
        service: Arc<McpProviderAuthService>,
        server: &McpServer,
        is_current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, String> {
        let binding = mcp_provider_grant_binding(server)?;
        Ok(Self { service, server: server.clone(), binding, is_current })
    }

    fn current(&self) -> Result<(), String> {
        if (self.is_current)() { Ok(()) } else { Err("This MCP connection is no longer current.".to_owned()) }
    }

    /// The bearer token, after proving the grant still covers this exact connection.
    pub fn token(&self) -> Result<String, String> {
        self.current()?;
        if self.service.grant(&self.server.id)?.as_deref() != Some(self.binding.as_str()) {
            return Err("Approve this provider credential in Settings → Skills & Connectors → Connectors on this device before connecting."
                .to_owned());
        }
        let provider_id = self.server.auth_provider.as_deref().unwrap_or_default();
        let token = match self.service.resolve_token(provider_id) {
            Ok(token) => token.unwrap_or_default(),
            Err(ProviderTokenRefusal::Refused(message)) => return Err(message),
            Err(ProviderTokenRefusal::Unavailable) => {
                return Err(
                    "The selected provider credential could not be read. Check it in Settings → Models & Providers → Providers.".to_owned()
                );
            }
        };
        let usable = !token.is_empty()
            && token.chars().count() <= 32_768
            && !token.chars().any(|character| (character as u32) <= 32 || character as u32 == 127);
        if !usable {
            return Err(
                "The selected provider does not have a usable bearer credential. Sign in or choose another provider."
                    .to_owned(),
            );
        }
        self.current()?;
        Ok(token)
    }
}

impl aiden_mcp::http_transport::HttpAuthProvider for ProviderAuthHeader {
    fn token(&self) -> Result<Option<String>, McpError> {
        ProviderAuthHeader::token(self).map(Some).map_err(McpError::io)
    }

    fn on_unauthorized(&self, _challenge: &aiden_mcp::http_transport::AuthChallenge) -> Result<(), McpError> {
        // A provider-key rejection is final: the response body is dropped by the transport and the
        // server is never asked again with this credential during the operation.
        Err(McpError::io("The MCP server rejected the authenticated request."))
    }
}
