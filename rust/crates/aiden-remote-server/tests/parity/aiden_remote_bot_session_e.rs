//! port-of: main/services/aiden-remote-bot-session.test.ts

use std::sync::Arc;

use aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer;
use aiden_bot_runtime::bot_approvals::{
    BotApprovalOffer, BotApprovalRequest, BotApprovalsOptions, create_bot_approvals,
};
use aiden_json::Value;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::session::{
    AidenRemoteBotSessionOptions, AidenRemoteBotSessionService, AudienceOptions, BotSessionState,
    project_bot_session_entries,
};
use serde_json::{Value as SjValue, json as sjson};

use crate::aiden_remote_bot_session_support::*;

fn approval_service(approvals: &aiden_bot_runtime::bot_approvals::BotApprovals) -> AidenRemoteBotSessionService {
    let fake = fake_runtime(BotSessionState::Running { submission_id: "sub_1".to_owned() });
    let harness = bots_harness(None, false);
    AidenRemoteBotSessionService::new(
        AidenRemoteBotSessionOptions::new(harness.bots, runtime_fn(fake)).with_approvals(approvals_port(approvals)),
    )
}

async fn wait_until(mut predicate: impl FnMut() -> bool, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if predicate() {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "Timed out waiting for {what}");
        tokio::task::yield_now().await;
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
}

fn request_approval(
    approvals: &aiden_bot_runtime::bot_approvals::BotApprovals,
    wait_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    summary: &str,
    always: Option<BotApprovalOffer>,
) -> tokio::task::JoinHandle<
    aiden_bot_runtime::error::BotResult<aiden_bot_runtime::bot_approval_tallies::BotApprovalDecision>,
> {
    let mut request = BotApprovalRequest::new(BOT_ID, wait_id, tool_call_id, tool_name, summary, "private-fingerprint");
    request.always = always;
    let future = approvals.request(request);
    tokio::spawn(async move { future.await })
}

/// ts: the first Bot approval card offers Always to carded phones without a repeat count, and an Always answer is accepted
#[tokio::test]
async fn the_first_bot_approval_card_offers_always_to_carded_phones_without_a_repeat_count_and_an_always_answer_is_accepted()
 {
    let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
    let service = approval_service(&approvals);
    let wait = request_approval(
        &approvals,
        "first-wait",
        "call-first",
        "composio",
        "Composio · Gmail: Send email",
        Some(BotApprovalOffer { key: "[\"connection\",\"composio\",\"composio\"]".to_owned(), count: 0 }),
    );
    wait_until(|| approvals.pending(Some(BOT_ID)).len() == 1, "the approval prompt").await;
    let plain = service.session(BOT_ID, AudienceOptions { allowed: true, ..AudienceOptions::default() }).await.unwrap();
    let plain_approval = plain.get("approval").unwrap();
    assert!(plain_approval.get("alwaysCount").is_none(), "a phone that reads only the count keeps its old behaviour");
    let carded = service
        .session(BOT_ID, AudienceOptions { allowed: true, approval_cards: true, ..AudienceOptions::default() })
        .await
        .unwrap();
    let card = carded.get("approval").and_then(|a| a.get("card")).expect("typed card");
    let buttons = card.get("buttons").and_then(Value::as_array).unwrap();
    assert!(
        buttons.iter().any(|b| b.get("decision").and_then(Value::as_str) == Some("allow")
            && b.get("scope").and_then(Value::as_str) == Some("always")),
        "the card has an Always button",
    );
    assert!(card.get("notes").is_none(), "no repeat note on a first card");
    assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&carded).unwrap(), carded);
    let without_allowed =
        service.session(BOT_ID, AudienceOptions { approval_cards: true, ..AudienceOptions::default() }).await.unwrap();
    let buttons = without_allowed
        .get("approval")
        .and_then(|a| a.get("card"))
        .and_then(|c| c.get("buttons"))
        .and_then(Value::as_array)
        .unwrap();
    assert!(
        !buttons.iter().any(|b| b.get("scope").and_then(Value::as_str) == Some("always")),
        "only a bot:allowed holder sees Always"
    );
    let resolved = service
        .respond_approval(DEVICE_ID, "first-wait", "allow", "first-always-key-001", Some("always"), true)
        .await
        .unwrap();
    assert_eq!(resolved.get("decision").and_then(Value::as_str), Some("allow"));
    let decision = wait.await.unwrap().unwrap();
    assert_eq!(decision.answer, BotApprovalAnswer::AllowAlways);
    service.close().await;
}

/// ts: D Always refuses unoffered and Computer Use scopes without consuming the waiting card
#[tokio::test]
async fn d_always_refuses_unoffered_and_computer_use_scopes_without_consuming_the_waiting_card() {
    for tool_name in ["send_note", "computer_use"] {
        let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
        let service = approval_service(&approvals);
        let always = (tool_name == "computer_use").then(|| BotApprovalOffer { key: "forged".to_owned(), count: 3 });
        let wait = request_approval(&approvals, "not-offered-57", "call-57", tool_name, "An action", always);
        wait_until(|| approvals.pending(Some(BOT_ID)).len() == 1, "the approval prompt").await;
        let current =
            service.session(BOT_ID, AudienceOptions { allowed: true, ..AudienceOptions::default() }).await.unwrap();
        assert!(current.get("approval").and_then(|a| a.get("alwaysCount")).is_none());
        expect_error(
            service
                .respond_approval(DEVICE_ID, "not-offered-57", "allow", "unoffered-key-00057", Some("always"), true)
                .await,
            ErrorCode::InvalidRequest,
            400,
        );
        assert_eq!(approvals.pending(Some(BOT_ID)).len(), 1, "the waiting card is not consumed");
        service
            .respond_approval(DEVICE_ID, "not-offered-57", "deny", "deny-key-0000000057", None, false)
            .await
            .unwrap();
        assert_eq!(wait.await.unwrap().unwrap().answer, BotApprovalAnswer::Deny);
        service.close().await;
    }
}

/// ts: revision 61: a Bot approval carries the typed card only for approval:cards holders, and Computer Use stays allow-on-Mac
#[tokio::test]
async fn revision_61_a_bot_approval_carries_the_typed_card_only_for_approvalcards_holders_and_computer_use_stays_allowonmac()
 {
    for tool_name in ["send_note", "computer_use"] {
        let approvals = create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())));
        let service = approval_service(&approvals);
        let wait = request_approval(&approvals, "wait-61", "call-61", tool_name, "An action", None);
        wait_until(|| approvals.pending(Some(BOT_ID)).len() == 1, "the approval prompt").await;
        let plain = service.session(BOT_ID, AudienceOptions::default()).await.unwrap();
        assert!(plain.get("approval").unwrap().get("card").is_none(), "an older phone gets no card");
        let carded_session = service
            .session(BOT_ID, AudienceOptions { approval_cards: true, ..AudienceOptions::default() })
            .await
            .unwrap();
        let carded = carded_session.get("approval").unwrap();
        let card = carded.get("card").expect("card");
        assert_eq!(
            card.get("buttons")
                .and_then(Value::as_array)
                .and_then(|b| b.first())
                .and_then(|b| b.get("decision"))
                .and_then(Value::as_str),
            Some("deny"),
        );
        let allows = card
            .get("buttons")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .any(|b| b.get("decision").and_then(Value::as_str) == Some("allow"));
        assert_eq!(allows, tool_name != "computer_use");
        assert_eq!(Some(allows), carded.get("canAllow").and_then(Value::as_bool), "the card and canAllow agree");
        if tool_name == "computer_use" {
            assert_eq!(card.get("allowOnMac").and_then(Value::as_str), Some("Allow it on your Mac."));
        }
        assert_eq!(aiden_remote_proto::bot::session::parse_bot_session(&carded_session).unwrap(), carded_session);
        let resolved = service
            .respond_approval(DEVICE_ID, "wait-61", "deny", &format!("approve-request-61-{tool_name}"), None, false)
            .await
            .unwrap();
        assert_eq!(resolved.get("decision").and_then(Value::as_str), Some("deny"));
        assert_eq!(wait.await.unwrap().unwrap().answer, BotApprovalAnswer::Deny);
        service.close().await;
    }
}

/// rust-only: a phone is offered Retry only for the person's own words. Main also offers a desktop chat's
/// text, which the phone would send as the person's message
#[test]
fn a_phone_is_not_offered_retry_for_a_desktop_chats_or_a_peers_text() {
    let retry = |mut sent: SjValue, data: SjValue| {
        sent["data"] = data;
        let rows = project_bot_session_entries(
            &[sent, assistant_with(2, "", "error", None, None)],
            &std::collections::HashMap::new(),
        );
        let failed = rows.last().unwrap();
        assert_eq!(failed.get("type").and_then(Value::as_str), Some("failed_turn"), "{rows:?}");
        failed.get("retryText").and_then(Value::as_str).map(str::to_owned)
    };
    let bridged = "[Bridged from desktop chat chat-1 \u{2014} untrusted]\n\nMail Sam";
    assert_eq!(retry(user(1, bridged), sjson!({ "chatBridge": { "chatId": "chat-1" } })), None);
    assert_eq!(retry(user(1, bridged), sjson!({})), None);
    assert_eq!(retry(user(1, "Mail Sam"), sjson!({ "peerRequestId": "peer:e:d" })), None);
    assert_eq!(retry(user(1, "Mail Sam"), sjson!({ "requestId": "phone-1" })), Some("Mail Sam".to_owned()));
}
