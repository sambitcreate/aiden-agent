//! port-of: main/services/bot-settings-changes/tool.test.ts

use aiden_bot_runtime::bot_tool_assembly::bot_history_tool_taints;
use aiden_bot_runtime::bot_tool_policy::{
    BotToolAuthority, BotToolFacts, BotToolTurn, bot_ingress_allows_tool, bot_tool_verdict_with_peer,
};
use aiden_bots::ingress::bot_intro_request_id;

/// ts: update_bot is offered on every turn but the self-intro, and never taints the chat
#[tokio::test]
async fn update_bot_is_offered_on_every_turn_but_the_self_intro_and_never_taints_the_chat() {
    let intro = bot_intro_request_id("bot:one");
    assert!(bot_ingress_allows_tool("update_bot", &[Some("desk-1")]));
    assert!(bot_ingress_allows_tool("update_bot", &[Some("routine:r1:1")]));
    assert!(!bot_ingress_allows_tool("update_bot", &[Some(intro.as_str())]));
    let facts = BotToolFacts::new(BotToolAuthority::default(), true, 0, false);
    for turn in [BotToolTurn::default(), BotToolTurn { routine: true, ..BotToolTurn::default() }] {
        let verdict = bot_tool_verdict_with_peer("update_bot", &facts, turn, None, false).await.unwrap();
        assert!(verdict.allowed, "update_bot is offered on every real turn");
    }
    assert!(!bot_history_tool_taints("update_bot"));
}
