//! Consolidated `computer_use` agent tool schema, validation, system prompt guidance,
//! and Bot rules approval adapter (`main/services/computer-use/tool.ts`,
//! `schema.ts`, and `main/services/bot-runtime/bot-computer-use-approval.ts`).

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use aiden_json::{Object, Value};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::contract::{COMPUTER_USE_AGENT_GUIDANCE, COMPUTER_USE_TOOL_DESCRIPTION, COMPUTER_USE_TOOL_NAME};
use crate::controller::{ComputerUseApprovalDescriptor, ComputerUseApprovalElement, ComputerUseController};
use crate::safety::normalize_computer_use_args;

/// Tool execution mode (`sequential`).
pub const COMPUTER_USE_EXECUTION_MODE: &str = "sequential";

/// Error returned when a durable Bot's Computer Use grant was revoked (`BOT_COMPUTER_USE_REVOKED_REASON`).
pub const BOT_COMPUTER_USE_REVOKED_REASON: &str = "Computer Use access was revoked. Ask the user to allow it again.";

/// Consolidated tool descriptor (`createComputerUseAgentTool`).
#[derive(Debug, Clone)]
pub struct ComputerUseToolDescriptor {
    /// Tool name (`computer_use`).
    pub name: &'static str,
    /// Execution mode (`sequential`).
    pub execution_mode: &'static str,
    /// Tool description.
    pub description: &'static str,
    /// Provider-compatible JSON Schema parameters.
    pub parameters: Value,
}

/// `ComputerUseParameters` from `schema.ts` as typebox publishes it, so a model reads the same
/// descriptions and limits in both apps. The action-specific rules are in `safety.rs`.
static PARAMETERS: LazyLock<Value> = LazyLock::new(|| {
    aiden_json::parse(include_str!("tool/parameters.json"))
        .unwrap_or_else(|error| panic!("the committed computer_use schema is valid JSON: {error}"))
});

/// The provider-compatible JSON Schema for `computer_use` (`ComputerUseParameters`).
///
/// Every array property uses an object `items` schema (never tuple-style array items), because some
/// OpenAI-compatible providers reject draft-07 tuples.
#[must_use]
pub fn computer_use_tool_parameters_schema() -> Value {
    PARAMETERS.clone()
}

/// Returns the consolidated `computer_use` agent tool descriptor (`createComputerUseAgentTool`).
#[must_use]
pub fn computer_use_tool_descriptor() -> ComputerUseToolDescriptor {
    ComputerUseToolDescriptor {
        name: COMPUTER_USE_TOOL_NAME,
        execution_mode: COMPUTER_USE_EXECUTION_MODE,
        description: COMPUTER_USE_TOOL_DESCRIPTION,
        parameters: computer_use_tool_parameters_schema(),
    }
}

/// Validates raw tool call arguments against the `computer_use` schema
/// (`validateToolArguments` contract).
pub fn validate_computer_use_tool_arguments(arguments: &Value) -> Result<Object, String> {
    normalize_computer_use_args(arguments).map_err(|err| format!("Validation failed for tool \"computer_use\": {err}"))
}

/// Returns the Computer Use system prompt section when `computer_use` is in
/// `offered_tools`, or `None` when it is not offered.
#[must_use]
pub fn computer_use_system_prompt_section(offered_tools: &BTreeSet<String>) -> Option<&'static str> {
    if offered_tools.contains(COMPUTER_USE_TOOL_NAME) { Some(COMPUTER_USE_AGENT_GUIDANCE) } else { None }
}

/// Classifier action summary for a durable Bot's Computer Use call (`BotClassifiableAction`).
/// Never includes typed text or field values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotClassifiableComputerUseAction {
    /// Always `"computer_use"`.
    pub surface: String,
    /// Normalized action name.
    pub action: String,
    /// Target application name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Target window title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    /// Touched element identity (role + label only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element: Option<ComputerUseApprovalElement>,
    /// Focused element identity (role + label only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focused_element: Option<ComputerUseApprovalElement>,
    /// Whether any secure text field was visible in the capture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secure_field_in_capture: Option<bool>,
    /// Menu bar path when action is `menu`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu_path: Option<Vec<String>>,
    /// Key chord when action is `key`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
}

/// Access port re-checked before every Bot Computer Use call and before authorizing an approved card.
#[async_trait]
pub trait BotComputerUseAccess: Send + Sync {
    /// Whether the Bot still has Computer Use access.
    async fn granted(&self) -> bool;
    /// Called when the grant was revoked.
    async fn revoke(&self);
}

/// Async authorization callback returned by [`bot_computer_use_approval`].
pub type BotApprovalCallback = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send>;

/// Deferred authorization callback returned by [`bot_computer_use_approval`].
pub struct BotApprovalPrompt {
    /// Human-readable approval summary (includes exact typed text for the user card).
    pub summary: String,
    /// Authorizes the call after re-checking `access.granted()`.
    pub on_allow: BotApprovalCallback,
}

/// Result of [`bot_computer_use_approval`].
pub struct BotComputerUseApprovalResult {
    /// `None` for read-only observations; `Some` for mutating actions.
    pub approval: Option<BotApprovalPrompt>,
    /// Classifier payload (never carries typed text or field values).
    pub action: Option<BotClassifiableComputerUseAction>,
}

fn classifiable_action(args: &Object, descriptor: &ComputerUseApprovalDescriptor) -> BotClassifiableComputerUseAction {
    let action_name = args.get("action").and_then(Value::as_str).unwrap_or_default().to_owned();
    let keys =
        if action_name == "key" { args.get("keys").and_then(Value::as_str).map(ToOwned::to_owned) } else { None };
    BotClassifiableComputerUseAction {
        surface: "computer_use".to_owned(),
        action: action_name,
        app: descriptor.target.app.clone(),
        window_title: descriptor.target.title.clone(),
        element: descriptor.element.clone(),
        focused_element: descriptor.focused_element.clone(),
        secure_field_in_capture: if descriptor.secure_field_in_capture == Some(true) { Some(true) } else { None },
        menu_path: descriptor.menu_path.clone(),
        keys,
    }
}

/// Evaluates a durable Bot's Computer Use call (`botComputerUseApproval`).
pub async fn bot_computer_use_approval(
    controller: Arc<ComputerUseController>,
    call_id: String,
    raw_args: Value,
    cancel: Option<CancellationToken>,
    access: Arc<dyn BotComputerUseAccess>,
) -> Result<BotComputerUseApprovalResult, String> {
    if !access.granted().await {
        access.revoke().await;
        return Err(BOT_COMPUTER_USE_REVOKED_REASON.to_owned());
    }
    let normalized = normalize_computer_use_args(&raw_args).map_err(|e| e.to_string())?;
    let descriptor = controller.approval_for(&raw_args, cancel).await.map_err(|e| e.to_string())?;
    let Some(descriptor) = descriptor else {
        return Ok(BotComputerUseApprovalResult { approval: None, action: None });
    };
    let action = classifiable_action(&normalized, &descriptor);
    let summary = descriptor.summary.clone();
    let on_allow: BotApprovalCallback = Box::new(move || {
        Box::pin(async move {
            if !access.granted().await {
                access.revoke().await;
                return Err(BOT_COMPUTER_USE_REVOKED_REASON.to_owned());
            }
            controller.authorize(&call_id, &raw_args, &descriptor).map_err(|e| e.to_string())
        })
    });
    Ok(BotComputerUseApprovalResult { approval: Some(BotApprovalPrompt { summary, on_allow }), action: Some(action) })
}
