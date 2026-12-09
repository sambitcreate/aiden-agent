//! Goal round start request builder (`main/services/goal/goal-round-start.ts`).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwedTurnContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inline_visuals: Option<bool>,
    #[serde(default)]
    pub exclude_tool_names: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedTurnStartParams {
    pub chat_id: String,
    pub workspace_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
    pub inline_visuals: Option<bool>,
    pub messages: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedTurnStartOptions {
    pub turn_id: String,
    pub usage_source: String,
    pub allow_subagents: bool,
    pub goal_round: bool,
    pub exclude_tool_names: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedTurnStartRequest {
    pub params: OwedTurnStartParams,
    pub options: OwedTurnStartOptions,
}

pub fn goal_round_start_request(chat_id: &str, context: &OwedTurnContext, stream_id: &str) -> OwedTurnStartRequest {
    OwedTurnStartRequest {
        params: OwedTurnStartParams {
            chat_id: chat_id.to_owned(),
            workspace_id: context.workspace_id.clone(),
            provider_id: context.provider_id.clone(),
            model: context.model.clone(),
            thinking_level: context.thinking_level.clone(),
            inline_visuals: context.inline_visuals,
            messages: Vec::new(),
        },
        options: OwedTurnStartOptions {
            turn_id: stream_id.to_owned(),
            usage_source: "chat".to_owned(),
            allow_subagents: true,
            goal_round: true,
            exclude_tool_names: context.exclude_tool_names.clone(),
        },
    }
}
