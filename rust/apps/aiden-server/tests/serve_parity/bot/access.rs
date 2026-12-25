//! What a Bot may do on `aiden serve`: the shared capability store alone decides
//! (`packages/cli/src/bots.ts`, `main/services/bot-runtime-authority.ts`).

use std::sync::Arc;

use aiden_bots::capability::shared::BOT_FULL_ACCESS_NOTICE_VERSION;
use aiden_server::daemon_turns::DaemonChats;
use aiden_server::serve_startup::CliBots;
use serde_json::{Value, json};

use crate::serve_parity::bots_and_subagents::open_live_bots;
use crate::serve_parity::support::temp_dir;

async fn acknowledge(bots: &Arc<CliBots>, argument: &str) -> Result<Value, String> {
    bots.command(&["acknowledge".into(), argument.to_owned()]).await
}

fn decision(version: &str, decision: &str) -> String {
    json!({ "version": version, "decision": decision, "confirmedForeground": true }).to_string()
}

/// `parseBotNoticeAcknowledgement` (renderer/shared/bot-capabilities.ts:450-466).
#[tokio::test(flavor = "multi_thread")]
async fn only_an_exact_acknowledgement_accepts_full_access() {
    let tmp = temp_dir();
    let bots = open_live_bots(tmp.path(), DaemonChats::new(tmp.path())).await;
    let current = BOT_FULL_ACCESS_NOTICE_VERSION;
    let unconfirmed = json!({ "version": current, "decision": "continue_full", "confirmedForeground": false });
    let extra = json!({
        "version": current, "decision": "continue_full", "confirmedForeground": true, "audience": "cli:local",
    });
    for refused in [
        "{}".to_owned(),
        "acknowledge".to_owned(),
        "null".to_owned(),
        decision(current, "continue-full"),
        decision(current, "acknowledged"),
        decision("bot-full-access-v0", "continue_full"),
        json!({ "decision": "continue_full" }).to_string(),
        unconfirmed.to_string(),
        extra.to_string(),
    ] {
        assert!(acknowledge(&bots, &refused).await.is_err(), "{refused} was accepted");
        let notice = bots.command(&["notice".into()]).await.unwrap();
        assert_eq!(notice["requiresAcknowledgement"], json!(true), "{refused} saved {notice}");
    }
    let accepted = acknowledge(&bots, &decision(current, "continue_full")).await.unwrap();
    assert_eq!(accepted["acceptedDecision"], json!("continue_full"));
    assert_eq!(accepted["requiresAcknowledgement"], json!(false));
    bots.stop().await;
}

/// `acknowledgeNotice` (main/services/bot-capability-store-core.ts): full access is not taken back this way.
#[tokio::test(flavor = "multi_thread")]
async fn asking_to_customize_after_full_access_was_accepted_is_refused() {
    let tmp = temp_dir();
    let bots = open_live_bots(tmp.path(), DaemonChats::new(tmp.path())).await;
    let current = BOT_FULL_ACCESS_NOTICE_VERSION;
    let _ = acknowledge(&bots, &decision(current, "continue_full")).await.unwrap();
    assert!(acknowledge(&bots, &decision(current, "customize_first")).await.is_err());
    let notice = bots.command(&["notice".into()]).await.unwrap();
    assert_eq!(notice["acceptedDecision"], json!("continue_full"));
    bots.stop().await;
}
