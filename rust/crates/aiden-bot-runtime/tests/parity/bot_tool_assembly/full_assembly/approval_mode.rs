//! Settings → Approvals in a Bot's turn.

use super::*;

/// rust-only: an approval mode that can't be read stays at Ask, whatever the person set before
#[tokio::test]
async fn an_approval_mode_that_cannot_be_read_still_asks() {
    for (mode, asked) in [(Ok(ApprovalMode::Never), 0), (Err("EACCES: settings".to_owned()), 1)] {
        let (send, read) = (counting(&send_tool()), mode.clone());
        let offered = Arc::clone(&send);
        let fixture = Fixture::new(
            full(&bot_home()),
            FixtureOptions {
                candidates: Some(Arc::new(move |_| vec![mcp_candidate(Arc::clone(&offered) as Arc<dyn AgentTool>)])),
                approval_mode: Some(Arc::new(move || read.clone())),
                ..FixtureOptions::default()
            },
        );
        let send = tool_invocation("send-1", &send_tool(), json!({ "text": "s" }));
        let turn = TurnOptions { content: "go".to_owned(), ..TurnOptions::default() };
        fixture.run_turn(turn, vec![tool_step(vec![send]), plain_step("done")]).await;
        assert_eq!(fixture.approvals().len(), asked, "{mode:?}");
    }
}
