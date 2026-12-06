//! `main/services/mcp-oauth-identity.ts`: which OAuth client Aiden is for one MCP server, and the
//! session binding derived from it.

use aiden_mcp::presets::mcp_oauth_client_name_for_server;
use aiden_mcp::server::{McpServer, mcp_oauth_metadata_url_for_server};

use crate::client::DEFAULT_MCP_OAUTH_CLIENT_NAME;
use crate::session::mcp_authorization_binding;

/// `McpOAuthClientIdentity`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpOAuthClientIdentity {
    /// A client registered with the provider by hand.
    PreRegistered {
        /// `oauthClientId`.
        client_id: String,
        /// `oauthClientSecret`, when configured.
        client_secret: Option<String>,
    },
    /// Dynamic registration (or a Client ID Metadata Document) under this client name.
    Dynamic {
        /// The client name.
        client_name: String,
    },
}

/// `mcpOAuthClientIdentity`.
pub fn mcp_oauth_client_identity(server: &McpServer) -> McpOAuthClientIdentity {
    if let Some(client_id) = server.oauth_client_id.clone().filter(|id| !id.is_empty()) {
        return McpOAuthClientIdentity::PreRegistered {
            client_id,
            client_secret: server.oauth_client_secret.clone().filter(|secret| !secret.is_empty()),
        };
    }
    McpOAuthClientIdentity::Dynamic { client_name: mcp_oauth_client_name_for_server(server).to_owned() }
}

/// `mcpOAuthClientIdentityKey`: the identity part of a session binding. The default dynamic
/// client adds nothing, and a secret is never part of it.
pub fn mcp_oauth_client_identity_key(identity: &McpOAuthClientIdentity) -> Option<String> {
    match identity {
        McpOAuthClientIdentity::PreRegistered { client_id, .. } => Some(format!("client_id:{client_id}")),
        McpOAuthClientIdentity::Dynamic { client_name } if client_name == DEFAULT_MCP_OAUTH_CLIENT_NAME => None,
        McpOAuthClientIdentity::Dynamic { client_name } => Some(format!("client_name:{client_name}")),
    }
}

/// `mcpOAuthBindingForServer`: the binding a server's stored OAuth session must carry.
pub fn mcp_oauth_binding_for_server(server: &McpServer) -> Result<String, String> {
    let Some(url) = &server.url else {
        return Err("This MCP server needs a URL.".to_owned());
    };
    let metadata_url = mcp_oauth_metadata_url_for_server(server)?;
    let identity = mcp_oauth_client_identity_key(&mcp_oauth_client_identity(server));
    mcp_authorization_binding(url, metadata_url.as_deref(), identity.as_deref())
}
