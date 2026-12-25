//! F-D and F-F: the card of a helper's connector call that changes something shows what is sent, and
//! says when an earlier try of the same call may already have done it (`subagent-mcp-mutation.ts`,
//! `chat-approval-card.tsx:786-801`). The connector is a loopback service.

use aiden_e2e::AppHarness;
use aiden_json::Value;
use aiden_mcp::server::{McpServer, McpTransport};

use super::{Mode, allow_until, call, launch, scenario};
use crate::mcp_provider_auth::fake_provider_mcp::FakeProviderMcpServer;

/// Adds one connector, "mail", whose tools `names` change things.
pub(super) fn add_connector(app: &AppHarness, names: &[&str]) -> std::sync::Arc<FakeProviderMcpServer> {
    let schema =
        aiden_json::json!({"type": "object", "properties": {"to": {"type": "string"}, "text": {"type": "string"}}});
    let tools = names
        .iter()
        .map(|name| aiden_json::json!({"name": name, "inputSchema": schema, "annotations": {"readOnlyHint": false}}))
        .collect();
    let fake = FakeProviderMcpServer::start_serving(Value::Array(tools), true);
    let server = McpServer {
        id: "mail".to_owned(),
        name: "Mail".to_owned(),
        transport: McpTransport::Http,
        url: Some(fake.service_url.clone()),
        enabled: true,
        ..McpServer::default()
    };
    app.state()
        .services
        .stores
        .portable
        .update(
            |doc| {
                if let Some(doc) = doc.as_object_mut() {
                    doc.insert("mcpServers", Value::Array(vec![server.to_value()]));
                }
                Ok(())
            },
            &|| true,
            None,
        )
        .expect("save mcpServers");
    fake
}

/// An Ask workspace with that connector.
fn launch_with_connector(names: &[&str]) -> (AppHarness, std::sync::Arc<FakeProviderMcpServer>) {
    let app = launch(Mode::Ask);
    let fake = add_connector(&app, names);
    (app, fake)
}

/// Runs one helper that calls `tool` twice with the same arguments; returns its cards and what it was told.
fn send_twice(app: &mut AppHarness, tool: &str) -> (Vec<(String, String)>, String) {
    let arguments = || aiden_json::json!({ "to": "sam@example.test", "text": "The report is ready." });
    let name = format!("mcp__mail__{tool}");
    let marker = "E2E helper that sends a mail";
    let child = scenario(app, marker, vec![call(&name, arguments()), call(&name, arguments())], "Sent as asked.");
    let prompt = "Helper permissions: have the mail sent.";
    scenario(
        app,
        prompt,
        vec![call(
            "subagent",
            aiden_json::json!({
                "execution": "foreground",
                "capabilities": {
                    "workspaceRead": false, "workspaceWrite": false, "web": false, "mcp": [],
                    "mcpMutations": [{ "serverId": "mail", "tools": [tool] }]
                },
                "tasks": [{ "role": "scout", "label": "Send it", "task": marker }]
            }),
        )],
        "The mail helper is back.",
    );
    app.send_with_button(prompt);
    let cards = allow_until(app, "The mail helper is back.");
    (cards, format!("{:?}", child.state().results))
}

#[test]
fn a_connector_change_asks_with_its_arguments_shown() {
    let (mut app, fake) = launch_with_connector(&["send_mail"]);
    let (cards, told) = send_twice(&mut app, "send_mail");
    let (label, shown) = &cards[0];
    assert_eq!(label, "Allow once");
    assert!(shown.contains("sam@example.test") && shown.contains("The report is ready."), "{shown}");
    assert!(cards.iter().all(|(label, _)| label == "Allow once"), "the first call was answered: {told}");
    // One outbound call for a foreground helper (subagent-foreground-persistence-v2.ts:405).
    assert_eq!(fake.called_tools(), ["send_mail"]);
}

#[test]
fn a_repeat_of_a_call_without_an_answer_warns_that_it_may_have_happened() {
    let (mut app, fake) = launch_with_connector(&["silent_send"]);
    let (cards, told) = send_twice(&mut app, "silent_send");
    let labels: Vec<&str> = cards.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, ["Allow once", "Allow once after unknown outcome"], "{told}");
    assert_eq!(fake.called_tools(), ["silent_send"], "the helper's one outbound call is used up");
}

/// `isError` is optional in the protocol: a service that leaves it out did what it was asked.
#[test]
fn an_answer_without_is_error_is_a_success_and_a_repeat_gives_no_warning() {
    let (mut app, fake) = launch_with_connector(&["plain_send"]);
    let (cards, told) = send_twice(&mut app, "plain_send");
    let labels: Vec<&str> = cards.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, ["Allow once", "Allow once"], "{told}");
    assert!(told.contains("plain_send answered"), "the helper hears the answer: {told}");
    assert_eq!(fake.called_tools(), ["plain_send"]);
}

/// A helper in the background and the chat's own turn that ask at the same time: the second card
/// waits behind the first and says so (`chat-pane.tsx:4747` `approvals[0]`, `chat-approval-card.tsx`
/// `pendingCount`), and each answer reaches its own asker.
#[test]
fn cards_of_a_helper_and_its_chat_are_answered_one_after_the_other() {
    let (mut app, fake) = launch_with_connector(&["send_mail"]);
    let marker = "E2E background mail helper beside its chat";
    let mail = aiden_json::json!({ "to": "sam@example.test", "text": "The report is ready." });
    let child = scenario(&app, marker, vec![call("mcp__mail__send_mail", mail)], "Sent as asked.");
    let prompt = "Helper permissions: work beside a background helper.";
    let done = "The lead has done its own part.";
    let shell = |name: &str| {
        let command = format!("echo {name} > {name}.txt");
        call("run_command", aiden_json::json!({ "command": command, "description": "Write a note" }))
    };
    scenario(
        &app,
        prompt,
        vec![
            call(
                "subagent",
                aiden_json::json!({
                    "execution": "background",
                    "capabilities": {
                        "workspaceRead": false, "workspaceWrite": false, "web": false, "mcp": [],
                        "mcpMutations": [{ "serverId": "mail", "tools": ["send_mail"] }]
                    },
                    "tasks": [{ "role": "scout", "label": "Send it", "task": marker }]
                }),
            ),
            // Its second command keeps the turn, and with it the helper's card, on screen.
            shell("lead"),
            shell("later"),
        ],
        done,
    );
    app.send_with_button(prompt);
    app.wait_until("both cards wait", |a| a.has_text_containing("1 of 2"));
    let helper_first = app.has_text_containing("Send it wants to call mail:send_mail");
    app.click_button("Deny");
    let other = if helper_first { "echo lead > lead.txt" } else { "Send it wants to call mail:send_mail" };
    app.wait_until("the other card", |a| a.has_text_containing(other));
    allow_until(&mut app, done);
    app.wait_until("the helper ends", |_| child.state().completed);
    let written = |name: &str| app.workspace_dir().join(format!("{name}.txt")).exists();
    assert_eq!((written("lead"), written("later")), (helper_first, true), "only the allowed ones ran");
    assert_eq!(fake.called_tools().is_empty(), helper_first, "only the allowed ones ran");
}
