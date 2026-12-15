//! Target-aware Telegram tools available only to Telegram-interactive Aiden generations.
//! Port of `main/services/telegram/telegram-agent-tools.ts`.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::direct_runtime::{
    TelegramDirectAttachmentInput, TelegramDirectMessageInput, TelegramDirectRuntime, TelegramDirectVoiceInput,
    TelegramThreadSelector, get_telegram_direct_runtime,
};

/// Result returned by a Telegram agent tool execution.
#[derive(Debug, Clone, PartialEq)]
pub struct TelegramAgentToolResult {
    pub text: String,
    pub value: Value,
}

/// Executable Telegram agent tool definition.
#[async_trait]
pub trait TelegramAgentTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn label(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn parameters_schema(&self) -> Value;
    async fn execute(&self, call_id: &str, params: Value) -> Result<TelegramAgentToolResult, String>;
}

fn require_runtime() -> Result<Arc<dyn TelegramDirectRuntime>, String> {
    get_telegram_direct_runtime().ok_or_else(|| "Telegram direct delivery is unavailable.".to_owned())
}

fn parse_thread(val: Option<&Value>) -> Option<TelegramThreadSelector> {
    match val {
        Some(Value::Number(n)) => n.as_i64().map(TelegramThreadSelector::Id),
        Some(Value::String(s)) => Some(TelegramThreadSelector::Name(s.clone())),
        _ => None,
    }
}

fn profile_schema() -> Value {
    json!({ "type": "string", "description": "Named Telegram bot profile; defaults to the active profile." })
}

fn thread_schema() -> Value {
    json!({ "anyOf": [
        { "type": "string", "description": "Case-insensitive live thread name." },
        { "type": "integer", "minimum": 1, "description": "Live Telegram thread id." }
    ] })
}

fn ok_result(value: Value) -> Result<TelegramAgentToolResult, String> {
    let text = serde_json::to_string(&value).map_err(|e| e.to_string())?;
    Ok(TelegramAgentToolResult { text, value })
}

struct TelegramHelpTool;

#[async_trait]
impl TelegramAgentTool for TelegramHelpTool {
    fn name(&self) -> &'static str {
        "telegram_help"
    }
    fn label(&self) -> &'static str {
        "Telegram Help"
    }
    fn description(&self) -> &'static str {
        "List paired Telegram profiles and their live thread targets before direct delivery."
    }
    fn parameters_schema(&self) -> Value {
        json!({ "type": "object", "properties": {} })
    }
    async fn execute(&self, _call_id: &str, _params: Value) -> Result<TelegramAgentToolResult, String> {
        let rt = require_runtime()?;
        let profiles = rt.list_profiles().await?;
        let mut entries = Vec::with_capacity(profiles.len());
        for profile in profiles {
            let targets = rt.list_targets(Some(&profile.name)).await?;
            entries.push(json!({
                "profile": profile.name,
                "paired": profile.allowed_user_id.is_some(),
                "hasToken": profile.has_token,
                "targets": targets,
            }));
        }
        ok_result(json!({ "profiles": entries }))
    }
}

struct TelegramMessageTool;

#[async_trait]
impl TelegramAgentTool for TelegramMessageTool {
    fn name(&self) -> &'static str {
        "telegram_message"
    }
    fn label(&self) -> &'static str {
        "Send Telegram Message"
    }
    fn description(&self) -> &'static str {
        "Send an explicit Markdown message to the paired owner or another live thread target."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["text"],
            "properties": {
                "text": { "type": "string", "minLength": 1 },
                "profile": profile_schema(),
                "thread": thread_schema()
            }
        })
    }
    async fn execute(&self, _call_id: &str, params: Value) -> Result<TelegramAgentToolResult, String> {
        let rt = require_runtime()?;
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "text is required".to_owned())?
            .to_owned();
        let profile = params.get("profile").and_then(Value::as_str).map(str::to_owned);
        let thread = parse_thread(params.get("thread"));
        rt.send_direct_message(TelegramDirectMessageInput { profile, thread, text }).await?;
        ok_result(json!({ "delivered": true }))
    }
}

struct TelegramAttachTool;

#[async_trait]
impl TelegramAgentTool for TelegramAttachTool {
    fn name(&self) -> &'static str {
        "telegram_attach"
    }
    fn label(&self) -> &'static str {
        "Send Telegram File"
    }
    fn description(&self) -> &'static str {
        "Send a regular file inside the destination target's authorized Aiden workspace."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["path"],
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "caption": { "type": "string" },
                "profile": profile_schema(),
                "thread": thread_schema()
            }
        })
    }
    async fn execute(&self, _call_id: &str, params: Value) -> Result<TelegramAgentToolResult, String> {
        let rt = require_runtime()?;
        let path = params
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "path is required".to_owned())?
            .to_owned();
        let caption = params.get("caption").and_then(Value::as_str).map(str::to_owned);
        let profile = params.get("profile").and_then(Value::as_str).map(str::to_owned);
        let thread = parse_thread(params.get("thread"));
        rt.send_direct_attachment(TelegramDirectAttachmentInput { profile, thread, path, caption }).await?;
        ok_result(json!({ "delivered": true }))
    }
}

struct TelegramVoiceTool;

#[async_trait]
impl TelegramAgentTool for TelegramVoiceTool {
    fn name(&self) -> &'static str {
        "telegram_voice"
    }
    fn label(&self) -> &'static str {
        "Send Telegram Voice"
    }
    fn description(&self) -> &'static str {
        "Synthesize and send Telegram-native voice through a registered Aiden Telegram TTS provider."
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["text"],
            "properties": {
                "text": { "type": "string", "minLength": 1 },
                "lang": { "type": "string" },
                "rate": { "type": "string" },
                "profile": profile_schema(),
                "thread": thread_schema()
            }
        })
    }
    async fn execute(&self, _call_id: &str, params: Value) -> Result<TelegramAgentToolResult, String> {
        let rt = require_runtime()?;
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "text is required".to_owned())?
            .to_owned();
        let lang = params.get("lang").and_then(Value::as_str).map(str::to_owned);
        let rate = params.get("rate").and_then(Value::as_str).map(str::to_owned);
        let profile = params.get("profile").and_then(Value::as_str).map(str::to_owned);
        let thread = parse_thread(params.get("thread"));
        rt.send_direct_voice(TelegramDirectVoiceInput { profile, thread, text, lang, rate }).await?;
        ok_result(json!({ "delivered": true }))
    }
}

/// Build the 4 direct Telegram agent tools (`telegram_help`, `telegram_message`, `telegram_attach`, `telegram_voice`).
pub fn build_telegram_agent_tools() -> Vec<Arc<dyn TelegramAgentTool>> {
    vec![
        Arc::new(TelegramHelpTool),
        Arc::new(TelegramMessageTool),
        Arc::new(TelegramAttachTool),
        Arc::new(TelegramVoiceTool),
    ]
}
