//! Settings → Connections → Apps using Aiden handler layer (`main/handlers/aiden-mcp.ts`).
//!
//! Validates app input/ids, enforces active-window ownership, revokes issued apps if the
//! asking window closes before delivery, and strips credentials from every other channel.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::server::{AidenMcpAppProjection, AidenMcpServerStatus, IssuedAidenMcpApp};
use crate::tools::AidenMcpAccessLevel;

/// Maximum length of an app's display name in Unicode scalar values (code points).
pub const MAX_APP_NAME_LENGTH: usize = 80;

/// Validated input for `remote:mcpIssueApp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AidenMcpAppInput {
    pub name: String,
    pub access: AidenMcpAccessLevel,
}

/// Public app record returned to Settings (never carries a credential digest or revokedAt).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpAppView {
    pub id: String,
    pub name: String,
    pub access: AidenMcpAccessLevel,
    pub created_at: i64,
    pub last_seen_at: i64,
}

impl From<AidenMcpAppProjection> for AidenMcpAppView {
    fn from(app: AidenMcpAppProjection) -> Self {
        Self {
            id: app.id,
            name: app.name,
            access: app.access,
            created_at: app.created_at,
            last_seen_at: app.last_seen_at,
        }
    }
}

/// One-time answer to `remote:mcpIssueApp`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpIssuedAppView {
    pub credential: String,
    pub app: AidenMcpAppView,
}

/// Public provenance view for a chat started by an outside app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AidenMcpChatProvenanceView {
    pub name: String,
    pub started_at: i64,
}

/// The six channels exposed to Settings → Connections → Apps using Aiden.
pub const AIDEN_MCP_CHANNELS: [&str; 6] = [
    "remote:mcpChatProvenance",
    "remote:mcpIssueApp",
    "remote:mcpListApps",
    "remote:mcpRevokeApp",
    "remote:mcpSetEnabled",
    "remote:mcpStatus",
];

/// `parseAidenMcpAppInput`: validates `{ name, access }` from JSON or renderer input.
pub fn parse_aiden_mcp_app_input(value: &Value) -> Result<AidenMcpAppInput, String> {
    let Some(map) = value.as_object() else {
        return Err("Invalid app details.".to_owned());
    };
    let name = map.get("name").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if name.is_empty() || name.chars().count() > MAX_APP_NAME_LENGTH {
        return Err("Give the app a name of up to 80 characters.".to_owned());
    }
    let access = match map.get("access").and_then(Value::as_str) {
        Some("read") => AidenMcpAccessLevel::Read,
        Some("supervised") => AidenMcpAccessLevel::Supervised,
        _ => return Err("Choose Read only or Supervised.".to_owned()),
    };
    Ok(AidenMcpAppInput { name: name.to_owned(), access })
}

/// `parseAidenMcpAppId`: outside apps share the `device_` identifier space.
pub fn parse_aiden_mcp_app_id(value: &Value) -> Result<String, String> {
    let Some(raw) = value.as_str() else {
        return Err("Invalid app identifier.".to_owned());
    };
    validate_aiden_mcp_app_id(raw)?;
    Ok(raw.to_owned())
}

/// Validates a string app identifier (`device_` prefix, <= 128 bytes, `[A-Za-z0-9_-]+`).
pub fn validate_aiden_mcp_app_id(raw: &str) -> Result<(), String> {
    if !raw.starts_with("device_")
        || raw.len() > 128
        || !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("Invalid app identifier.".to_owned());
    }
    Ok(())
}

/// Validates a chat identifier (`1..=128` bytes).
pub fn parse_chat_id(value: &Value) -> Result<String, String> {
    let Some(raw) = value.as_str() else {
        return Err("Invalid chat identifier.".to_owned());
    };
    if raw.is_empty() || raw.len() > 128 {
        return Err("Invalid chat identifier.".to_owned());
    }
    Ok(raw.to_owned())
}

/// Owner window handle returned when checking channel authority.
pub trait AidenMcpOwnerDocument: Send + Sync {
    fn is_destroyed(&self) -> bool;
}

/// Authorizes requests from the active Aiden window.
pub trait AidenMcpOwnerGuard: Send + Sync {
    fn owner(&self) -> Result<Box<dyn AidenMcpOwnerDocument>, String>;
}

/// Service interface backing the six `remote:mcp*` channels.
#[async_trait]
pub trait AidenMcpHandlerService: Send + Sync {
    async fn status(&self) -> Result<AidenMcpServerStatus, String>;
    async fn set_enabled(&self, enabled: bool) -> Result<AidenMcpServerStatus, String>;
    async fn issue_app(&self, input: AidenMcpAppInput) -> Result<IssuedAidenMcpApp, String>;
    async fn list_apps(&self) -> Result<Vec<AidenMcpAppProjection>, String>;
    async fn revoke_app(&self, app_id: &str) -> Result<bool, String>;
    async fn chat_provenance(&self, chat_id: &str) -> Result<Option<AidenMcpChatProvenanceView>, String>;
}

/// Registered channel dispatcher mirroring `registerAidenMcpHandlers`.
pub struct AidenMcpHandlers<O, S> {
    owner: O,
    service: S,
}

impl<O: AidenMcpOwnerGuard, S: AidenMcpHandlerService> AidenMcpHandlers<O, S> {
    pub fn new(owner: O, service: S) -> Self {
        Self { owner, service }
    }

    pub fn channels(&self) -> Vec<&'static str> {
        let mut out = AIDEN_MCP_CHANNELS.to_vec();
        out.sort_unstable();
        out
    }

    pub async fn invoke(&self, channel: &str, arg: Value) -> Result<Value, String> {
        match channel {
            "remote:mcpStatus" => {
                self.owner.owner()?;
                let status = self.service.status().await?;
                serde_json::to_value(status).map_err(|e| e.to_string())
            }
            "remote:mcpSetEnabled" => {
                let Some(enabled) = arg.as_bool() else {
                    return Err("Invalid MCP server setting.".to_owned());
                };
                self.owner.owner()?;
                let status = self.service.set_enabled(enabled).await?;
                serde_json::to_value(status).map_err(|e| e.to_string())
            }
            "remote:mcpIssueApp" => {
                let parsed = parse_aiden_mcp_app_input(&arg)?;
                let document = self.owner.owner()?;
                let issued = self.service.issue_app(parsed).await?;
                if document.is_destroyed() {
                    drop(self.service.revoke_app(&issued.app.id).await);
                    return Err("The window that added this app closed.".to_owned());
                }
                let view =
                    AidenMcpIssuedAppView { credential: issued.credential, app: AidenMcpAppView::from(issued.app) };
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "remote:mcpListApps" => {
                self.owner.owner()?;
                let mut live: Vec<AidenMcpAppView> = self
                    .service
                    .list_apps()
                    .await?
                    .into_iter()
                    .filter(|app| app.revoked_at.is_none())
                    .map(AidenMcpAppView::from)
                    .collect();
                live.sort_by_key(|left| std::cmp::Reverse(left.created_at));
                serde_json::to_value(live).map_err(|e| e.to_string())
            }
            "remote:mcpRevokeApp" => {
                let id = parse_aiden_mcp_app_id(&arg)?;
                self.owner.owner()?;
                let revoked = self.service.revoke_app(&id).await?;
                Ok(json!({ "revoked": revoked }))
            }
            "remote:mcpChatProvenance" => {
                let id = parse_chat_id(&arg)?;
                self.owner.owner()?;
                let provenance = self.service.chat_provenance(&id).await?;
                serde_json::to_value(provenance).map_err(|e| e.to_string())
            }
            other => Err(format!("Unknown channel: {other}")),
        }
    }
}
