//! The rules classifier's view of a mutating connection (MCP) tool call:
//! `main/services/bot-rules/mcp-action.ts`.
//!
//! Read-only tools are not classified, since they change nothing a rule covers. Arguments
//! never reach the classifier, except the Composio app action names a call runs, which only
//! add classes.

use serde_json::Value;

use super::classify::{BotActionAnnotations, BotClassifiableAction, BotDestructive};
use super::composio::{
    ComposioCallShape, composio_call_shape, composio_classified_operations, is_composio_service_tool_descriptor,
    summarize_tool_call,
};
use super::mcp_support::{
    BotToolFacts, McpToolClassification, McpToolGrantEffect, SubagentMcpRemoteTool, annotations_of,
    classify_subagent_mcp_tool_v2,
};

const MAX_DESCRIPTION_CHARS: usize = 2_000;

/// The `mcp` classifier input for `name`, or `None` when it is not a granted, mutating
/// connection tool.
pub fn describe_mcp_action(name: &str, args: &Value, facts: &dyn BotToolFacts) -> Option<BotClassifiableAction> {
    let grant = facts.mcp_tools().get(name)?;
    if grant.effect != McpToolGrantEffect::Mutating {
        return None;
    }
    let live: Option<SubagentMcpRemoteTool> = facts.mcp_tool_descriptor(name);
    let connection = facts
        .connections()
        .iter()
        .find(|candidate| candidate.tools.iter().any(|tool| tool == grant || tool.tool_id == grant.tool_id));
    let effect = classify_subagent_mcp_tool_v2(
        live.as_ref().and_then(|tool| tool.annotations.as_ref()),
        live.as_ref().and_then(|tool| tool.execution.as_ref()),
    );
    let annotations: Option<BotActionAnnotations> =
        annotations_of(live.as_ref().and_then(|tool| tool.annotations.as_ref()));
    let description = live
        .as_ref()
        .and_then(|tool| tool.description.as_deref())
        .map(|text| text.chars().take(MAX_DESCRIPTION_CHARS).collect::<String>())
        .filter(|text| !text.is_empty());
    // One Composio tool runs any enabled app action: the classifier reads the actions this
    // call names, so "Gmail: Send email" meets the send rule.
    let composio = if is_composio_service_tool_descriptor(live.as_ref()) { composio_call_shape(args) } else { None };
    let operations = composio_classified_operations(composio.as_ref());
    let destructive = match effect {
        Some(McpToolClassification::Mutating(profile)) => profile.destructive,
        _ => super::mcp_support::McpDestructive::Unknown,
    };
    let destructive = match destructive {
        super::mcp_support::McpDestructive::Destructive => BotDestructive::Destructive,
        super::mcp_support::McpDestructive::Additive => BotDestructive::Additive,
        super::mcp_support::McpDestructive::Unknown => BotDestructive::Unknown,
    };
    let never_remembered = matches!(composio, Some(ComposioCallShape::Call { unbounded: true, .. })).then_some(true);
    Some(BotClassifiableAction::Mcp {
        model_name: name.to_owned(),
        server_id: connection.map(|candidate| candidate.source_id.clone()).unwrap_or_default(),
        remote_name: live.as_ref().map_or_else(|| grant.name.clone(), |tool| tool.name.clone()),
        summary: summarize_tool_call(name, args),
        description,
        annotations,
        destructive,
        operations: (!operations.is_empty()).then_some(operations),
        never_remembered,
    })
}
