//! The tools a served turn answers itself wait for hooks and approval like every other tool
//! (`packages/cli/src/daemon-chats.ts:1012-1130`).

use std::time::Duration;

use aiden_json::{Value, json};
use aiden_server::daemon_turns::{DaemonApprovalDecision, WorkspaceAccess};

use super::support::{
    BeginTurnOpts, DaemonFixture, FixtureOptions, assistant_messages, begin_turn, call_tool, reply, tool_result_seen,
};

const VISUAL: &str = "<Card><Text>Hello</Text></Card>";

/// rust-only: in an Ask workspace the person decides whether a second model gets the chat
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_opinion_waits_for_the_person_in_an_ask_workspace() {
    for (decision, consultations) in [(DaemonApprovalDecision::Deny, 0), (DaemonApprovalDecision::Allow, 1)] {
        let f = DaemonFixture::new(FixtureOptions { access: Some(WorkspaceAccess::Ask), ..Default::default() }).await;
        let reviewer = json!({ "providerId": f.provider_id.as_str(), "modelId": "test" });
        f.server.push_step(call_tool("advisor", reviewer));
        f.server.push_step(reply("Finished"));
        f.server.push_step(reply("Finished"));
        let turn =
            begin_turn(&f.daemon, &f.workspace, &f.provider_id, "advised", BeginTurnOpts::default()).await.unwrap();
        let card = turn.owner.next("chat:approval");
        let card = tokio::time::timeout(Duration::from_secs(20), card).await.expect("a card");
        let field = |key: &str| card.get(key).and_then(Value::as_str).unwrap();
        assert_eq!(field("toolName"), "advisor");
        assert!(field("summary").contains(&f.provider_id), "the card names the reviewer: {card:?}");
        assert_eq!(f.server.request_count(), 1, "nothing is sent before the answer");
        assert!(f.daemon.approve(field("approvalId"), decision, &turn.owner.document_id));
        f.daemon.wait_for_chat_idle("advised").await;
        let sent = aiden_json::to_string(&Value::Array(f.server.request_bodies()));
        assert_eq!(sent.matches("tool-free advisor to another model").count(), consultations, "{sent}");
        assert_eq!(turn.owner.of("chat:done").len(), 1);
        f.daemon.stop().await;
    }
}

/// rust-only: hooks see a visual before it is shown and after it
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hooks_guard_a_visual() {
    let refuse = json!({ "decision": "block", "reason": "No pictures." });
    let add = json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": "HOOK_NOTE" } });
    for (event, output, seen, shown) in
        [("PreToolUse", refuse, "No pictures.", 0), ("PostToolUse", add, "HOOK_NOTE", 1)]
    {
        let command = format!("echo '{}'", aiden_json::to_string(&output));
        let hooks = json!({ event: [{ "hooks": [{ "type": "command", "command": command }] }] });
        let f = DaemonFixture::new(FixtureOptions { hooks: Some(hooks), ..Default::default() }).await;
        f.server.push_step(call_tool("render_ui", json!({ "title": "Card", "markup": VISUAL })));
        f.server.push_step(reply("Finished"));
        let _ = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "drawn", BeginTurnOpts::default()).await.unwrap();
        f.daemon.wait_for_chat_idle("drawn").await;
        let told = tool_result_seen(&f.server.request_bodies()[1]);
        assert!(told.contains(seen), "{event}: {told}");
        let [saved] = &assistant_messages(&f.daemon, "drawn")[..] else { panic!("one reply") };
        assert_eq!(saved.get("uiVisuals").and_then(Value::as_array).map_or(0, Vec::len), shown, "{event}");
        f.daemon.stop().await;
    }
}

/// rust-only: access that goes from Full to Ask while a hook runs counts for the very call the hook saw
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn access_lowered_during_a_hook_asks_for_the_same_call() {
    let lower = r#"sed 's/"full"/"ask"/' workspaces.json > w.new && mv w.new workspaces.json"#;
    let hooks = json!({ "PreToolUse": [{ "hooks": [{ "type": "command", "command": lower }] }] });
    let f = DaemonFixture::new(FixtureOptions { hooks: Some(hooks), ..Default::default() }).await;
    f.server.push_step(call_tool("run_command", json!({ "command": "touch ran" })));
    f.server.push_step(reply("Finished"));
    let turn = begin_turn(&f.daemon, &f.workspace, &f.provider_id, "lowered", BeginTurnOpts::default()).await.unwrap();
    let card = turn.owner.next("chat:approval");
    let card = tokio::time::timeout(Duration::from_secs(20), card).await.expect("a card");
    let id = card.get("approvalId").and_then(Value::as_str).unwrap();
    assert!(f.daemon.approve(id, DaemonApprovalDecision::Deny, &turn.owner.document_id));
    f.daemon.wait_for_chat_idle("lowered").await;
    assert!(!f.dir.join("ran").exists());
    f.daemon.stop().await;
}
