//! Two Aidens on one profile: the one that has the Bots answers the messages between them
//! (`initializeBotSessionRuntime` in main/services/bot-runtime/bot-session-lifecycle-core.ts:88-124).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aiden_bot_runtime::profile_lock::{ProfileLockResult, acquire_bot_profile_lock};
use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageLedgerOptions, BotMessageReserve, create_bot_message_ledger,
};
use aiden_bots::messages::shared::{BotMessageOutcome, bot_message_request_id};
use aiden_e2e::{Options, pause};

use super::super::bot_live_chat::outside_content::{create_bot, launch};
use super::DEADLINE_MS;

const DELIVERY: &str = "00000000-0000-4000-8000-000000000201";
const ASKED: &str = "When do we meet on Friday?";

fn ledger_file(user_data: &Path) -> PathBuf {
    user_data.join("bots").join("bot-messages.json")
}

fn ledger(user_data: &Path) -> std::sync::Arc<dyn BotMessageLedger> {
    let file = ledger_file(user_data);
    create_bot_message_ledger(BotMessageLedgerOptions::new(move || file.clone(), || i64::from(u32::MAX)))
}

/// A message from `bot-asks` to `bot-answers` that nobody took yet.
fn waiting() -> BotMessageDelivery {
    let request = bot_message_request_id("bot-asks", 1, DELIVERY);
    BotMessageDelivery {
        id: DELIVERY.to_owned(),
        from_bot_id: "bot-asks".to_owned(),
        to_bot_id: "bot-answers".to_owned(),
        hop: 1,
        parent_delivery_id: None,
        child_delivery_id: None,
        target_request_id: request.clone(),
        submission_id: None,
        created_at: i64::from(u32::MAX),
        deadline: i64::try_from(DEADLINE_MS).unwrap(),
        settled_at: None,
        status: BotMessageDeliveryStatus::Delivered,
        outcome: None,
        message: ASKED.to_owned(),
        from_name: "bot-asks".to_owned(),
        to_name: "bot-answers".to_owned(),
        initial_answer: None,
        child_outcome: None,
        parent_fallback_outcome: None,
        child_reserved: None,
        replay_target: Some("bot-answers".to_owned()),
        task_id: None,
        waiting: Vec::new(),
        effects: vec![BotMessageEffect {
            id: format!("{DELIVERY}:target"),
            kind: BotMessageEffectKind::Target,
            bot_id: "bot-answers".to_owned(),
            request_id: Some(request),
            text: Some(ASKED.to_owned()),
            data: None,
            submission_id: None,
            acknowledged_at: None,
        }],
    }
}

/// rust-only: an app started while another Aiden has the Bots changes none of their messages, and answers
/// them once the other one is gone. It used to end every open message as failed
#[test]
fn the_messages_wait_while_another_aiden_has_the_bots() {
    let app = launch(Options::default().empty());
    create_bot(&app, "bot-asks");
    create_bot(&app, "bot-answers");
    let (other, saved) = (RefCell::new(None), RefCell::default());
    let mut app = app.relaunch_with(|profile| {
        let reserved = ledger(&profile.paths.user_data).reserve(waiting()).unwrap();
        assert!(matches!(reserved, BotMessageReserve::Row { .. }));
        *saved.borrow_mut() = std::fs::read(ledger_file(&profile.paths.user_data)).unwrap();
        match acquire_bot_profile_lock(&profile.paths.user_data.join("bots")).unwrap() {
            ProfileLockResult::Ok(lock) => *other.borrow_mut() = Some(lock),
            ProfileLockResult::Refused { .. } => panic!("the app that quit still has the Bots"),
        }
    });
    let user_data = app.state().paths.user_data.clone();
    let row = || ledger(&user_data).get(DELIVERY).unwrap().unwrap();
    for _ in 0..20 {
        app.pump();
        pause(Duration::from_millis(50));
    }
    assert_eq!(std::fs::read(ledger_file(&user_data)).unwrap(), *saved.borrow(), "{:#?}", row());

    other.take().expect("the lock").release().unwrap();
    app.wait_until("the message is answered", |_| row().outcome == Some(BotMessageOutcome::Replied));
    assert!(app.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(ASKED)));
}
