//! Rust-only: a helper's public-web egress asks the person first (TS child runner
//! `prepareOutboundApproval` -> `createSubagentOutboundApprovalBrokerV2`: "every exact web/MCP
//! invocation still receives one owner-bound, one-shot user grant"). No TS test drives this
//! through the app; these run a foreground researcher that requested `web` through the real
//! desktop supervisor, script its `web_search` call on the loopback fake provider, and answer the
//! approval card. Denying never reaches the search service; the refusal is what the child sees. A
//! helper has web search only while the chat's is on and ready (`llm-client.ts:2534`), so these turn
//! it on with a loopback search service.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

use crate::agent_flows::LoopbackServer;
use crate::helper_permissions::web_search::{search_service, searches, turn_on};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

/// The text of every tool result the child model saw, from requests whose user turn carries `marker`.
fn child_tool_results(app: &AppHarness, marker: &str) -> String {
    app.provider
        .requests()
        .into_iter()
        .filter_map(|request| {
            let messages = request.body.as_object()?.get("messages")?.as_array()?.clone();
            let is_child = messages.iter().any(|m| {
                m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user")
                    && aiden_json::to_string(m).contains(marker)
            });
            is_child.then(|| {
                messages
                    .iter()
                    .filter(|m| m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("tool"))
                    .map(aiden_json::to_string)
                    .collect::<String>()
            })
        })
        .collect()
}

fn start_web_helper(
    app: &mut AppHarness,
    service: &LoopbackServer,
    marker: &str,
    query: &str,
) -> aiden_fake_provider::ToolScenarioHandle {
    app.finish_lm_studio_onboarding();
    turn_on(app, service, "exa", "anonymous");
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: vec![ScriptedCall {
                name: "web_search".to_owned(),
                arguments: object(aiden_json::json!({ "query": query })),
            }],
            final_text: "Searched as asked.".to_owned(),
        })
        .expect("enqueue child");
    let prompt = format!("Outbound approval: research {query} with a helper.");
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.clone(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "capabilities": { "workspaceRead": false, "workspaceWrite": false, "web": true, "mcp": [] },
                    "tasks": [{ "role": "scout", "label": "Look it up", "task": marker }]
                })),
            }],
            final_text: "The helper finished.".to_owned(),
        })
        .expect("enqueue parent");
    app.send_with_button(&prompt);
    child
}

/// The helper's `web_search` waits for a card naming the exact query; Deny blocks it and the
/// child is told the person refused.
#[test]
fn a_helpers_web_search_waits_for_a_one_shot_card_and_deny_blocks_it() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    let marker = "E2E outbound approval child (deny)";
    let service = search_service();
    let child = start_web_helper(&mut app, &service, marker, "aiden release notes");
    app.wait_until("outbound approval card", |a| {
        a.has_text_containing("Search the public web") && a.button("Deny").is_some()
    });
    assert!(app.has_text_containing("Query: \"aiden release notes\""));
    app.click_button("Deny");
    app.wait_until("parent turn settles", |a| a.has_text_containing("The helper finished."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    let results = child_tool_results(&app, marker);
    assert!(results.contains("The user denied this subagent action."), "{results}");
    assert!(searches(&service).is_empty(), "nothing was sent");
}

/// Allow once lets exactly that call through the gate: the child's call reaches the search
/// service once, and the person was asked exactly once.
#[test]
fn allow_once_lets_that_one_web_search_through_the_gate() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    let marker = "E2E outbound approval child (allow)";
    let service = search_service();
    let child = start_web_helper(&mut app, &service, marker, "aiden changelog");
    app.wait_until("outbound approval card", |a| {
        a.has_text_containing("Search the public web") && a.button("Allow once").is_some()
    });
    assert!(app.has_text_containing("Query: \"aiden changelog\""));
    app.click_button("Allow once");
    app.wait_until("parent turn settles", |a| a.has_text_containing("The helper finished."));
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    let results = child_tool_results(&app, marker);
    assert!(results.contains("What the search found."), "the child saw its web_search result: {results}");
    assert_eq!(searches(&service).len(), 1, "one search was sent");
    assert!(!results.contains("The user denied this subagent action."), "{results}");
    assert!(!results.contains("does not have a live one-shot approval"), "{results}");
    assert!(app.button("Allow once").is_none(), "one call, one card");
}
