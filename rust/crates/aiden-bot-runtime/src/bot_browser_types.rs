//! Shared Bot-browser service, ownership and probe types
//! (`main/services/browser/service.ts`, `renderer-document-owner.ts`, `renderer/shared/browser.ts`).

use std::sync::Arc;

use aiden_browser::policies::BrowserApprovalTarget;
use aiden_browser::tools::{BrowserAbortSignal, BrowserToolCommandResult};
use aiden_browser::types::{BrowserHoldReason, BrowserState};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::BotResult;

/// `BrowserFieldProbe`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserFieldProbe {
    /// HTML tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Input type.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub input_type: Option<String>,
    /// Autocomplete tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autocomplete: Option<String>,
    /// ARIA role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Accessible name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessible_name: Option<String>,
    /// Form action host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_action_host: Option<String>,
}

impl BrowserFieldProbe {
    /// Convert into the rules classifier's field shape.
    pub fn to_classifier(&self) -> aiden_bots::rules::classify::BrowserField {
        aiden_bots::rules::classify::BrowserField {
            tag: self.tag.clone(),
            input_type: self.input_type.clone(),
            autocomplete: self.autocomplete.clone(),
            role: self.role.clone(),
            accessible_name: self.accessible_name.clone(),
            form_action_host: self.form_action_host.clone(),
        }
    }
}

/// `BrowserProbeTarget`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserProbeTarget {
    /// Element reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    /// CSS selector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// Playwright locator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    /// X coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    /// Y coordinate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// The focused element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    /// A click: read the control around the pressed element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click: Option<bool>,
}

/// The document owner of a Bot's browser (`RendererDocumentOwner`).
#[derive(Clone)]
pub struct BotBrowserOwner {
    /// Numeric owner id.
    pub id: u64,
    /// Document id.
    pub document_id: String,
    /// Whether the document was destroyed.
    pub is_destroyed: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl BotBrowserOwner {
    /// A live owner.
    pub fn new(id: u64, document_id: impl Into<String>) -> Self {
        Self { id, document_id: document_id.into(), is_destroyed: Arc::new(|| false) }
    }
}

/// `BrowserCommandContext` as the Bot browser passes it.
#[derive(Clone, Default)]
pub struct BotBrowserCommandContext {
    /// `"agent"` or `"user"`.
    pub source: String,
    /// The call's abort signal.
    pub signal: Option<BrowserAbortSignal>,
    /// Whether the model reads images.
    pub supports_images: bool,
    /// Credential boundary active.
    pub credential_boundary: bool,
    /// Re-check the approval immediately before the effect.
    pub before_effect: Option<Arc<dyn Fn() -> BotResult<()> + Send + Sync>>,
}

/// The browser service as both the Bot's tools and its hand-off opener use it.
#[async_trait]
pub trait BotBrowserService: Send + Sync {
    /// Workspace browser state.
    fn get_state(&self, workspace_id: &str) -> BrowserState;
    /// The Bot's browser state .
    fn get_bot_state(&self, workspace_id: &str) -> BrowserState;
    /// Run one command.
    async fn command(
        &self,
        workspace_id: &str,
        command: Value,
        context: BotBrowserCommandContext,
    ) -> Result<BrowserToolCommandResult, String>;
    /// The live approval target of a tab.
    fn get_approval_target(&self, workspace_id: &str, tab_id: Option<&str>) -> BrowserApprovalTarget;
    /// Whether a renderer document owns this workspace's browser.
    fn has_owner(&self, workspace_id: &str) -> bool;
    /// Transfer ownership to a live application document.
    fn transfer_owner(&self, workspace_id: &str, owner: BotBrowserOwner);
    /// Probe the element a call targets.
    async fn probe_agent_target(
        &self,
        workspace_id: &str,
        tab_id: &str,
        target: BrowserProbeTarget,
    ) -> Result<Option<BrowserFieldProbe>, String>;
    /// Close every tab of a deleted Bot.
    fn close_bot_tabs(&self, bot_id: &str);
    /// Hold a tab for the person.
    fn hold(&self, workspace_id: &str, tab_id: &str, hold_id: &str, reason: BrowserHoldReason, show: bool);
    /// Release a hold by id.
    fn release(&self, workspace_id: &str, hold_id: &str);
}

/// A lookup returning a live application document to own a Bot's browser.
pub type BrowserOwnerMint = Arc<dyn Fn() -> Option<BotBrowserOwner> + Send + Sync>;
/// A service loader.
pub type BrowserServiceLoader = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Arc<dyn BotBrowserService>>> + Send>>
        + Send
        + Sync,
>;
