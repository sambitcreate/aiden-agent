//! rust-only: the cases of `main/services/bot-bridge-tool.test.ts` as of main #1129.
//!
//! The Bot's side: what a message from an ordinary chat may do. The tool's own part is in
//! `aiden-chat-orchestration`.
//!
//! port-of: main/services/bot-bridge-tool.test.ts

use aiden_bot_runtime::bot_owner_request::bot_run_started_by_owner;
use aiden_bot_runtime::bot_tool_policy::{
    BotToolAuthority, BotToolFacts, BotToolTurn, bot_ingress_allows_tool, bot_run_unattended, bot_tool_verdict,
    bot_turn_attended, bot_turn_of_request,
};
use aiden_bots::ingress::{BOT_PEER_TOOL_NAME, bot_ingress_refusal};
use aiden_bots::memory::tool::bot_memory_allowed;
use aiden_bots::messages::shared::{BotMessageChain, bot_message_chain_of};
use aiden_shared::bots::messages::{BotMessageTurnKind, bot_message_turn_of, chat_bridge_request_id};
use serde_json::json;

fn bridge() -> String {
    chat_bridge_request_id("chat-1", "00112233-4455-4677-8899-aabbccddeeff")
}

// port: "aiden_bots enforces explicit approval, privilege guard, non-owner bridge prefix, and notice-gated full access"
/// ts: aiden_bots enforces explicit approval, privilege guard, non-owner bridge prefix, and notice-gated full access
#[test]
fn a_chat_bridged_message_runs_unattended_and_never_as_the_owner() {
    let bridge = bridge();
    assert_eq!(bridge, "chat-bridge:chat-1:00112233-4455-4677-8899-aabbccddeeff");
    let ids = [Some(bridge.as_str())];
    assert!(!bot_run_started_by_owner(Some(&ids)));
    assert!(!aiden_bots::ingress::bot_run_started_by_owner(Some(&ids)));
    assert!(bot_turn_of_request(Some(&bridge)).chat_bridge);
    assert!(bot_run_unattended(&ids));
    assert!(!bot_turn_attended(&ids));
    assert_eq!(bot_message_turn_of(Some(&bridge)), BotMessageTurnKind::Unattended);
    assert_eq!(bot_message_chain_of(&[Some(bridge.clone())]), BotMessageChain::TooDeep);
    assert!(!bot_memory_allowed(&ids));
    for withheld in [
        "ask_user_question",
        "propose_skill",
        "propose_plan",
        "plan_step",
        "bot_list_rules",
        "aiden_usage",
        "wake_up",
        "message_bot",
        BOT_PEER_TOOL_NAME,
    ] {
        assert!(!bot_ingress_allows_tool(withheld, &ids), "{withheld} must be withheld");
        // The person joining the run later does not lend it their authority.
        assert!(!bot_ingress_allows_tool(withheld, &[Some(&bridge), Some("desk-1")]), "{withheld} joined");
        assert!(!bot_ingress_refusal(withheld, &ids).is_empty());
    }
    assert!(bot_ingress_allows_tool("web_search", &ids));
}

#[tokio::test]
async fn a_chat_bridged_turn_may_follow_chats_but_not_start_them() {
    let facts = BotToolFacts::new(BotToolAuthority::default(), true, 0, false);
    let turn = BotToolTurn { chat_bridge: true, ..BotToolTurn::default() };
    let started = bot_tool_verdict("workspace_chats", &facts, turn, Some(&json!({ "action": "start" }))).await.unwrap();
    assert_eq!(started.reason.as_deref(), Some("A chat-bridged turn can't start chats."));
    let read = bot_tool_verdict("workspace_chats", &facts, turn, Some(&json!({ "action": "read" }))).await.unwrap();
    assert!(read.allowed);
    for tool in
        ["message_bot", "propose_plan", "sign_in", "wake_up", "aiden_usage", "bot_list_rules", BOT_PEER_TOOL_NAME]
    {
        assert!(!bot_tool_verdict(tool, &facts, turn, None).await.unwrap().allowed, "{tool}");
    }
}

/// port: the `aiden_usage` and `bot_list_rules` verdicts of `botToolVerdict` in bot-tool-policy.ts.
#[tokio::test]
async fn a_bot_reads_itself_only_on_a_turn_of_its_own() {
    let facts = BotToolFacts::new(BotToolAuthority::default(), true, 0, false);
    let none = BotToolTurn::default();
    for (tool, refusal) in [
        ("aiden_usage", "Usage readout is unavailable on this Bot turn."),
        ("bot_list_rules", "Rules readout is unavailable on this Bot turn."),
    ] {
        for turn in [none, BotToolTurn { routine: true, ..none }] {
            assert!(bot_tool_verdict(tool, &facts, turn, None).await.unwrap().allowed, "{tool} {turn:?}");
        }
        for turn in [
            BotToolTurn { chat_bridge: true, ..none },
            BotToolTurn { bot_message: true, ..none },
            BotToolTurn { retired_ingress: true, ..none },
        ] {
            let verdict = bot_tool_verdict(tool, &facts, turn, None).await.unwrap();
            assert_eq!(verdict.reason.as_deref(), Some(refusal), "{turn:?}");
        }
        let peer = bot_tool_verdict(tool, &facts, BotToolTurn { peer: true, ..none }, None).await.unwrap();
        assert!(peer.reason.unwrap().starts_with("Peer work cannot"));
        assert!(!aiden_bot_runtime::bot_tool_assembly::bot_history_tool_taints(tool), "{tool}");
        assert!(aiden_bot_runtime::bot_tool_assembly::BOT_NON_TAINTING_TOOL_NAMES.contains(&tool));
    }
}
