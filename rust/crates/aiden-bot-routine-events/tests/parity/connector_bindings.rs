//! port-of: main/services/bot-routine-events/connector-bindings.test.ts

use aiden_bot_routine_events::connector_bindings::imcp_mail_tool_schema_eligible;
use aiden_bots::mcp_inventory::BotMcpRemoteTool;
use aiden_json::{Value, json};

fn tool(name: &str, annotations: Value, input_schema: Value) -> BotMcpRemoteTool {
    BotMcpRemoteTool {
        name: name.into(),
        description: None,
        input_schema: Some(input_schema),
        output_schema: None,
        annotations: Some(annotations),
        execution: None,
    }
}

/// ts: Mail eligibility requires the understood fixed read schema and affirmative trusted metadata
#[test]
fn mail_eligibility_requires_the_understood_fixed_read_schema_and_affirmative_trusted_metadata() {
    let annotations = json!({ "readOnlyHint": true, "openWorldHint": false });
    let search_schema = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "sender": { "type": "string" },
            "subject": { "type": "string" },
            "mailbox": { "type": "string" },
            "start": { "type": "string" },
            "end": { "type": "string" },
            "isRead": { "type": "boolean" },
            "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
            "cursor": { "type": "string" }
        }
    });
    let search = tool("mail_messages_search", annotations.clone(), search_schema.clone());
    assert!(imcp_mail_tool_schema_eligible(&search));
    assert!(imcp_mail_tool_schema_eligible(&tool(
        "mail_mailboxes_list",
        annotations.clone(),
        json!({ "type": "object", "additionalProperties": false, "properties": {} })
    )));

    let mut bad = Vec::new();
    let mut other_name = search.clone();
    other_name.name = "MULTI_EXECUTE".into();
    bad.push(other_name);
    bad.push(tool(
        "mail_messages_search",
        json!({ "readOnlyHint": false, "openWorldHint": false }),
        search_schema.clone(),
    ));
    bad.push(tool(
        "mail_messages_search",
        json!({ "readOnlyHint": true, "openWorldHint": true }),
        search_schema.clone(),
    ));
    let mut with_output = search.clone();
    with_output.output_schema = Some(json!({ "type": "object" }));
    bad.push(with_output);
    let mut with_execution = search.clone();
    with_execution.execution = Some(json!({ "taskSupport": "required" }));
    bad.push(with_execution);
    let mut required = search_schema.clone();
    required.as_object_mut().unwrap().insert("required", Value::from("mailbox"));
    bad.push(tool("mail_messages_search", annotations.clone(), required));
    let mut extra_allowed = search_schema.clone();
    extra_allowed.as_object_mut().unwrap().insert("additionalProperties", Value::Bool(true));
    bad.push(tool("mail_messages_search", annotations.clone(), extra_allowed));
    bad.push(tool(
        "mail_messages_search",
        annotations,
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": { "arbitrary_url": { "type": "string" } }
        }),
    ));
    for bad in bad {
        assert!(!imcp_mail_tool_schema_eligible(&bad), "{:?}", bad.name);
    }
}
