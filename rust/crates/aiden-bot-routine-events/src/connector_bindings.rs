//! Mail tool eligibility (`main/services/bot-routine-events/connector-bindings.ts`).

use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Object, Value};

fn property<'a>(properties: &'a Object, key: &str) -> Option<&'a Object> {
    properties.get(key).and_then(Value::as_object)
}

fn schema_eligible(tool: &BotMcpRemoteTool) -> bool {
    let Some(schema) = tool.input_schema.as_ref().and_then(Value::as_object) else { return false };
    let annotations = tool.annotations.as_ref().and_then(Value::as_object);
    let read_only = annotations.and_then(|a| a.get("readOnlyHint"));
    let open_world = annotations.and_then(|a| a.get("openWorldHint"));
    if schema.get("type").and_then(Value::as_str) != Some("object")
        || schema.get("additionalProperties") != Some(&Value::Bool(false))
        || read_only != Some(&Value::Bool(true))
        || open_world != Some(&Value::Bool(false))
        || tool.execution.is_some()
        || tool.output_schema.is_some()
    {
        return false;
    }
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else { return false };
    let mut keys: Vec<&str> = properties.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let empty_required = match schema.get("required") {
        None => true,
        Some(Value::Array(entries)) => entries.is_empty(),
        _ => false,
    };
    if tool.name == "mail_mailboxes_list" {
        return keys.is_empty() && empty_required;
    }
    if tool.name != "mail_messages_search"
        || keys != ["cursor", "end", "isRead", "limit", "mailbox", "sender", "start", "subject"]
    {
        return false;
    }
    let types_ok = keys.iter().all(|key| {
        let expected = match *key {
            "limit" => "integer",
            "isRead" => "boolean",
            _ => "string",
        };
        property(properties, key).and_then(|p| p.get("type")).and_then(Value::as_str) == Some(expected)
    });
    let limit_ok = keys.contains(&"limit")
        && property(properties, "limit").and_then(|p| p.get("minimum")) == Some(&Value::Number(1.0))
        && property(properties, "limit").and_then(|p| p.get("maximum")) == Some(&Value::Number(100.0));
    types_ok && limit_ok && empty_required
}

/// `imcpMailToolSchemaEligible`.
pub fn imcp_mail_tool_schema_eligible(tool: &BotMcpRemoteTool) -> bool {
    schema_eligible(tool)
}
