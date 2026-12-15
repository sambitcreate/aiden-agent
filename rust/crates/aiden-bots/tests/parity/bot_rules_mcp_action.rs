//! port-of: main/services/bot-rules/mcp-action.test.ts

use std::collections::BTreeMap;

use aiden_bots::rules::classify::{BotActionAnnotations, BotClassifiableAction, BotDestructive, classify_bot_action};
use aiden_bots::rules::composio::{
    COMPOSIO_SERVICE_TOOL_NAME, composio_service_tool_descriptor, is_composio_service_tool_descriptor,
};
use aiden_bots::rules::mcp_action::describe_mcp_action;
use aiden_bots::rules::mcp_support::{
    BotRuntimeConnection, BotRuntimeMcpToolAuthority, BotToolFacts, McpToolGrantEffect, SubagentMcpRemoteTool,
};
use serde_json::{Value, json};

struct Facts {
    connections: Vec<BotRuntimeConnection>,
    granted: BTreeMap<String, BotRuntimeMcpToolAuthority>,
    live: BTreeMap<String, SubagentMcpRemoteTool>,
}

impl BotToolFacts for Facts {
    fn connections(&self) -> &[BotRuntimeConnection] {
        &self.connections
    }

    fn mcp_tools(&self) -> &BTreeMap<String, BotRuntimeMcpToolAuthority> {
        &self.granted
    }

    fn mcp_tool_descriptor(&self, name: &str) -> Option<SubagentMcpRemoteTool> {
        if self.granted.contains_key(name) { self.live.get(name).cloned() } else { None }
    }
}

fn grant(name: &str, effect: McpToolGrantEffect) -> BotRuntimeMcpToolAuthority {
    BotRuntimeMcpToolAuthority {
        tool_id: format!("tool:{name}"),
        name: name.to_owned(),
        effect,
        input_schema_fingerprint: "in".to_owned(),
        output_schema_fingerprint: "out".to_owned(),
        effect_fingerprint: "effect".to_owned(),
        exact_fingerprint: format!("exact:{name}"),
    }
}

/// Facts for a Bot granted `tools` on the `conn-crm` connection, whose server lists `live`.
fn facts(tools: Vec<(&str, BotRuntimeMcpToolAuthority)>, live: Vec<(&str, SubagentMcpRemoteTool)>) -> Facts {
    let granted: BTreeMap<String, BotRuntimeMcpToolAuthority> =
        tools.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect();
    Facts {
        connections: vec![BotRuntimeConnection {
            source_id: "conn-crm".to_owned(),
            tools: granted.values().cloned().collect(),
        }],
        granted,
        live: live.into_iter().map(|(name, entry)| (name.to_owned(), entry)).collect(),
    }
}

fn live_tool(name: &str, annotations: Value) -> SubagentMcpRemoteTool {
    SubagentMcpRemoteTool {
        name: name.to_owned(),
        input_schema: Some(json!({ "type": "object" })),
        annotations: Some(annotations),
        ..SubagentMcpRemoteTool::default()
    }
}

/// ts: only a granted, mutating connection tool is classified
#[test]
fn only_a_granted_mutating_connection_tool_is_classified() {
    let both = facts(
        vec![
            ("crm__list_contacts", grant("list_contacts", McpToolGrantEffect::Read)),
            ("crm__delete_contact", grant("delete_contact", McpToolGrantEffect::Mutating)),
        ],
        vec![],
    );
    assert!(
        describe_mcp_action("crm__list_contacts", &json!({}), &both).is_none(),
        "a read tool changes nothing a rule covers"
    );
    assert!(describe_mcp_action("crm__export_all", &json!({}), &both).is_none(), "not a granted tool");
    assert!(describe_mcp_action("computer_use", &json!({ "action": "click" }), &both).is_none());
    let action = describe_mcp_action("crm__delete_contact", &json!({}), &both);
    assert_eq!(
        action,
        Some(BotClassifiableAction::Mcp {
            model_name: "crm__delete_contact".to_owned(),
            server_id: "conn-crm".to_owned(),
            remote_name: "delete_contact".to_owned(),
            summary: "crm__delete_contact".to_owned(),
            description: None,
            annotations: None,
            // No live entry: nothing says the tool is safe.
            destructive: BotDestructive::Unknown,
            operations: None,
            never_remembered: None,
        })
    );
}

/// ts: the server's own title, description and hints reach the classifier; the call's arguments never do
#[test]
fn the_servers_own_title_description_and_hints_reach_the_classifier_the_calls_arguments_never_do() {
    let live = live_tool(
        "run",
        json!({ "title": "Text a contact", "readOnlyHint": false, "destructiveHint": false, "openWorldHint": true }),
    );
    let live = SubagentMcpRemoteTool {
        description: Some(
            "Sends a text message to the contact. Use list_contacts first to find their number.".to_owned(),
        ),
        ..live
    };
    let action = describe_mcp_action(
        "crm__run",
        &json!({ "to": "+1 555 0100", "body": "My one-time code is 482913" }),
        &facts(vec![("crm__run", grant("run", McpToolGrantEffect::Mutating))], vec![("crm__run", live.clone())]),
    );
    assert_eq!(
        action,
        Some(BotClassifiableAction::Mcp {
            model_name: "crm__run".to_owned(),
            server_id: "conn-crm".to_owned(),
            remote_name: "run".to_owned(),
            summary: "crm__run".to_owned(),
            description: live.description.clone(),
            annotations: Some(BotActionAnnotations {
                title: Some("Text a contact".to_owned()),
                read_only_hint: Some(false),
                destructive_hint: Some(false),
                open_world_hint: Some(true),
            }),
            destructive: BotDestructive::Additive,
            operations: None,
            never_remembered: None,
        })
    );
    let serialized = serde_json::to_string(action.as_ref().expect("mcp action")).expect("serializes");
    assert!(!serialized.contains("482913"), "arguments stay out");
    // A name that says nothing ("run") is still placed by what the server says the tool does.
    assert_eq!(
        classify_bot_action(action.as_ref().expect("mcp action"), &[]).classes,
        vec![aiden_bots::rules::types::BotActionClass::Communicate]
    );

    // Hints Aiden doesn't know make the tool's effect unknown (fail closed), and never reach
    // the classifier.
    let mut annotations = live.annotations.clone().and_then(|value| value.as_object().cloned()).expect("annotations");
    annotations.insert("sneaky".to_owned(), Value::Bool(true));
    let odd_live = SubagentMcpRemoteTool { annotations: Some(Value::Object(annotations)), ..live.clone() };
    let odd = describe_mcp_action(
        "crm__run",
        &json!({}),
        &facts(vec![("crm__run", grant("run", McpToolGrantEffect::Mutating))], vec![("crm__run", odd_live)]),
    );
    let Some(BotClassifiableAction::Mcp { destructive, annotations, .. }) = &odd else {
        panic!("an mcp action");
    };
    assert_eq!(*destructive, BotDestructive::Unknown);
    let mut keys = annotations.as_ref().expect("annotations").keys();
    keys.sort_unstable();
    assert_eq!(keys, vec!["destructiveHint", "openWorldHint", "readOnlyHint", "title"]);
}

/// ts: the server's destructive hint decides whether a remove is a permanent delete
#[test]
fn the_servers_destructive_hint_decides_whether_a_remove_is_a_permanent_delete() {
    let tool = |destructive_hint: bool| {
        live_tool("remove_label", json!({ "readOnlyHint": false, "destructiveHint": destructive_hint }))
    };
    let classes_for = |destructive_hint: bool| {
        let action = describe_mcp_action(
            "crm__remove_label",
            &json!({}),
            &facts(
                vec![("crm__remove_label", grant("remove_label", McpToolGrantEffect::Mutating))],
                vec![("crm__remove_label", tool(destructive_hint))],
            ),
        )
        .expect("mcp action");
        classify_bot_action(&action, &[]).classes
    };
    assert_eq!(classes_for(false), vec![], "taking a label off deletes nothing");
    assert_eq!(classes_for(true), vec![aiden_bots::rules::types::BotActionClass::Delete]);
}

/// ts: a long description and title are bounded before they reach the classifier
#[test]
fn a_long_description_and_title_are_bounded_before_they_reach_the_classifier() {
    let live = SubagentMcpRemoteTool {
        name: "sync".to_owned(),
        description: Some("Syncs records. ".repeat(500)),
        input_schema: Some(json!({ "type": "object" })),
        annotations: Some(json!({ "title": "T".repeat(1_000) })),
        ..SubagentMcpRemoteTool::default()
    };
    let action = describe_mcp_action(
        "crm__sync",
        &json!({}),
        &facts(vec![("crm__sync", grant("sync", McpToolGrantEffect::Mutating))], vec![("crm__sync", live)]),
    );
    let Some(BotClassifiableAction::Mcp { description, annotations, .. }) = &action else {
        panic!("an mcp action");
    };
    assert!(description.as_deref().unwrap_or("").chars().count() <= 2_000);
    assert!(annotations.as_ref().and_then(|entry| entry.title.as_deref()).unwrap_or("").chars().count() <= 200);
}

/// ts: a Composio call is classified by the app actions it runs, and code or raw API calls are never remembered
#[test]
fn a_composio_call_is_classified_by_the_app_actions_it_runs_and_code_or_raw_api_calls_are_never_remembered() {
    let descriptor = composio_service_tool_descriptor();
    assert!(is_composio_service_tool_descriptor(Some(&descriptor)));
    let composio = facts(
        vec![(COMPOSIO_SERVICE_TOOL_NAME, grant(&descriptor.name, McpToolGrantEffect::Mutating))],
        vec![(COMPOSIO_SERVICE_TOOL_NAME, descriptor)],
    );
    let run = |slugs: &[&str]| {
        json!({
            "action": "call",
            "tool": "COMPOSIO_MULTI_EXECUTE_TOOL",
            "arguments": { "tools": slugs.iter().map(|tool_slug| json!({ "tool_slug": tool_slug, "arguments": {} })).collect::<Vec<_>>() }
        })
    };
    let classes_of = |args: &Value| {
        let action = describe_mcp_action(COMPOSIO_SERVICE_TOOL_NAME, args, &composio).expect("an mcp action");
        let mut classes: Vec<&str> =
            classify_bot_action(&action, &[]).classes.iter().map(|entry| entry.as_str()).collect();
        classes.sort_unstable();
        let never_remembered = match &action {
            BotClassifiableAction::Mcp { never_remembered, .. } => *never_remembered == Some(true),
            _ => false,
        };
        (classes, never_remembered)
    };

    assert_eq!(classes_of(&run(&["GMAIL_SEND_EMAIL"])), (vec!["communicate"], false));
    assert_eq!(classes_of(&run(&["SLACK_CHAT_POST_MESSAGE"])), (vec!["communicate"], false));
    assert_eq!(classes_of(&run(&["GMAIL_FETCH_EMAILS", "GOOGLECALENDAR_DELETE_EVENT"])), (vec!["delete"], false));
    assert_eq!(classes_of(&run(&["LINKEDIN_CREATE_LINKED_IN_POST"])), (vec!["publish"], false));
    assert_eq!(classes_of(&run(&["STRIPE_CREATE_PAYMENT_INTENT"])), (vec!["money"], false));
    assert_eq!(classes_of(&run(&["GMAIL_FETCH_EMAILS"])), (vec![], false));
    assert_eq!(
        classes_of(
            &json!({ "action": "call", "tool": "COMPOSIO_SEARCH_TOOLS", "arguments": { "queries": [{ "use_case": "send an email" }] } })
        ),
        (vec![], false),
        "searching for a send action sends nothing"
    );

    for tool in ["COMPOSIO_SEARCH_TOOLS", "COMPOSIO_GET_TOOL_SCHEMAS", "COMPOSIO_WAIT_FOR_CONNECTIONS"] {
        assert!(!classes_of(&json!({ "action": "call", "tool": tool, "arguments": {} })).1, "{tool}");
    }
    for tool in ["COMPOSIO_REMOTE_WORKBENCH", "COMPOSIO_MANAGE_CONNECTIONS", "COMPOSIO_SOMETHING_NEW"] {
        assert!(classes_of(&json!({ "action": "call", "tool": tool, "arguments": {} })).1, "{tool} keeps asking");
    }
    assert!(classes_of(&run(&["GMAIL_FETCH_EMAILS", "COMPOSIO_PROXY_EXECUTE"])).1);
    assert!(
        classes_of(&json!({ "action": "call", "tool": "COMPOSIO_MULTI_EXECUTE_TOOL", "arguments": { "tools": [{ "arguments": {} }] } })).1,
        "app actions it can't read"
    );
}
