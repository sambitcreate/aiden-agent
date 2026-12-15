//! port-of: renderer/shared/bot-messages.test.ts

use aiden_json::json;
use aiden_shared::bots::messages::{
    BotMessageChain, BotMessageStatusEntryData, BotMessageStatusOutcome, BotMessageTurnKind, bot_message_chain_of,
    bot_message_request_id, bot_message_status_line, bot_message_turn_of, bot_messaging_enabled, bot_reply_request_id,
};

const D: &str = "00112233-4455-4677-8899-aabbccddeeff";

/// ts: request ids round-trip colon Bot ids and malformed ids fail closed
#[test]
fn request_ids_round_trip_colon_bot_ids_and_malformed_ids_fail_closed() {
    let request_id = bot_message_request_id("bot:1", 2, D);
    assert_eq!(
        bot_message_turn_of(Some(&request_id)),
        BotMessageTurnKind::Message { from_bot_id: "bot:1".into(), hop: 2, delivery_id: D.into() }
    );
    for id in [
        format!("bot:x:3:{D}"),
        "bot:x:1:not-a-uuid".to_owned(),
        "botreply:".to_owned(),
        "routine:t:1".to_owned(),
        "tg:a:b:c:d".to_owned(),
        "intro:x".to_owned(),
    ] {
        assert_eq!(bot_message_turn_of(Some(&id)), BotMessageTurnKind::Unattended, "{id}");
    }
    for id in [None, Some("abc"), Some("remote:d:k")] {
        assert_eq!(bot_message_turn_of(id), BotMessageTurnKind::Person);
    }
}

/// ts: chains use the strictest input and refuse ambiguous parents
#[test]
fn chains_use_the_strictest_input_and_refuse_ambiguous_parents() {
    assert_eq!(
        bot_message_chain_of(&[None]),
        BotMessageChain::CanSend { hop: 1, parent_delivery_id: None, chain: Vec::new() }
    );
    let parent = bot_message_request_id("J", 1, D);
    assert_eq!(
        bot_message_chain_of(&[None, Some(&parent)]),
        BotMessageChain::CanSend { hop: 2, parent_delivery_id: Some(D.into()), chain: vec!["J".into()] }
    );
    let hop_two = bot_message_request_id("J", 2, D);
    let reply = bot_reply_request_id(D);
    for ids in [vec![hop_two.as_str()], vec!["unused", reply.as_str()], vec!["intro:x"], vec!["routine:t:1"]] {
        let mut wrapped: Vec<Option<&str>> = ids.iter().map(|id| Some(*id)).collect();
        if ids.first() == Some(&"unused") {
            wrapped[0] = None;
        }
        assert!(matches!(bot_message_chain_of(&wrapped), BotMessageChain::TooDeep), "{ids:?}");
    }
}

/// ts: switches default on and status copy is stable
#[test]
fn switches_default_on_and_status_copy_is_stable() {
    for settings in [None, Some(json!({})), Some(json!({"botMessaging": "no"}))] {
        assert!(bot_messaging_enabled(settings.as_ref()));
    }
    assert!(!bot_messaging_enabled(Some(&json!({"botMessaging": false}))));
    let lines = [
        (BotMessageStatusOutcome::WaitingApproval, "COS is waiting for you to approve: send"),
        (BotMessageStatusOutcome::Silent, "COS had nothing to add."),
        (BotMessageStatusOutcome::Expired, "COS didn't answer within 30 minutes."),
        (BotMessageStatusOutcome::GaveUp, "COS gave up: nobody approved send."),
        (BotMessageStatusOutcome::Failed, "COS couldn't answer."),
        (BotMessageStatusOutcome::RepliedWhilePaused, "COS replied"),
    ];
    for (outcome, line) in lines {
        let data = BotMessageStatusEntryData {
            delivery_id: D.into(),
            bot_id: "C".into(),
            bot_name: "COS".into(),
            outcome,
            wait_id: None,
            summary: Some("send".into()),
            text: None,
        };
        assert_eq!(bot_message_status_line(&data), line);
    }
}

/// ts: empty run inputs deny messaging while an actual unlabelled person input permits it
#[test]
fn empty_run_inputs_deny_messaging_while_an_actual_unlabelled_person_input_permits_it() {
    assert_eq!(bot_message_chain_of(&[]), BotMessageChain::TooDeep);
    assert_eq!(BotMessageChain::TOO_DEEP_CODE, "chain_too_deep");
    assert_eq!(
        bot_message_chain_of(&[None]),
        BotMessageChain::CanSend { hop: 1, parent_delivery_id: None, chain: Vec::new() }
    );
}
