//! port-of: main/services/bot-messages/tool.test.ts

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::messages::candidate::{
    MessageBotOfferBot, MessageBotOfferDeps, message_bot_candidate, message_bot_offer,
};
use aiden_bots::messages::courier::{BotMessagePost, BotMessagePostResult, BotMessageRefusal, BotMessageTarget};
use aiden_bots::messages::roster::BotRosterEntry;
use aiden_bots::messages::tool::{MessageBotTool, MessageBotToolCall, MessageBotToolDeps};
use aiden_json::Value;

fn peer(id: &str, paused: bool) -> BotRosterEntry {
    BotRosterEntry {
        id: id.to_owned(),
        name: format!("Bot {id}"),
        purpose: "helper".to_owned(),
        accepts_messages: !paused,
        sends_messages: true,
        unavailable: None,
    }
}

fn peers(ids: &[&str], paused: &[&str]) -> Vec<BotRosterEntry> {
    ids.iter().map(|id| peer(id, paused.contains(id))).collect()
}

fn plain_call(run_request_ids: Vec<Option<String>>) -> MessageBotToolCall {
    MessageBotToolCall {
        memo: Arc::new(|_key, value| Ok(value.clone())),
        run_request_ids: Arc::new(move || Ok(run_request_ids.clone())),
        signal: None,
        task_id: None,
    }
}

fn details_code(result: &aiden_bots::messages::tool::MessageBotToolResult) -> Option<String> {
    result.details.get("code").and_then(Value::as_str).map(str::to_owned)
}

/// ts: delivery memo and actual run request ids survive replay
#[test]
fn delivery_memo_and_actual_run_request_ids_survive_replay() {
    let posted: Arc<Mutex<Vec<BotMessagePost>>> = Arc::new(Mutex::new(Vec::new()));
    let memos: Arc<Mutex<HashMap<String, Value>>> = Arc::new(Mutex::new(HashMap::new()));
    let posted_by_tool = Arc::clone(&posted);
    let deps = MessageBotToolDeps::new(
        Arc::new(move |input: BotMessagePost| {
            posted_by_tool.lock().unwrap().push(input.clone());
            BotMessagePostResult::Sent {
                delivery_id: input.delivery_id.clone(),
                to: BotMessageTarget { id: "B".to_owned(), name: "Bee".to_owned() },
            }
        }),
        Arc::new(|| Ok(Vec::new())),
    );
    let memos_by_tool = Arc::clone(&memos);
    let call = MessageBotToolCall {
        memo: Arc::new(move |key, candidate| {
            let mut memos = memos_by_tool.lock().unwrap();
            if !memos.contains_key(key) {
                memos.insert(key.to_owned(), candidate.clone());
            }
            Ok(memos.get(key).cloned().unwrap())
        }),
        run_request_ids: Arc::new(|| Ok(vec![Some("bot:J:1:00112233-4455-4677-8899-aabbccddeeff".to_owned())])),
        signal: None,
        task_id: None,
    };
    let tool = MessageBotTool::new("A", deps, Some(call));
    let args = aiden_json::json!({"bot": "B", "message": "hello"});
    tool.execute(&args).expect("first send");
    tool.execute(&args).expect("second send");
    let posted = posted.lock().unwrap();
    assert_eq!(posted[0].delivery_id, posted[1].delivery_id);
    assert_eq!(posted[0].run_request_ids, vec![Some("bot:J:1:00112233-4455-4677-8899-aabbccddeeff".to_owned())]);
}

/// ts: refusals are error results
#[test]
fn refusals_are_error_results() {
    let candidate = message_bot_candidate(
        "A",
        &MessageBotToolDeps::new(
            Arc::new(|_input| BotMessagePostResult::Refused {
                code: BotMessageRefusal::AmbiguousBot,
                message: "Use an id".to_owned(),
                retry_after: None,
                bots: Some(vec!["Bee".to_owned(), "Bee".to_owned()]),
            }),
            Arc::new(|| Ok(peers(&["A", "B"], &[]))),
        ),
    );
    let bound = (candidate.bind)(plain_call(vec![None]));
    let result = bound.execute(&aiden_json::json!({"bot": "Bee", "message": "x"})).expect("execute");
    assert!(result.is_error);
    assert_eq!(details_code(&result).as_deref(), Some("ambiguous_bot"));
}

/// ts: the declaration is the same whatever the roster, and list returns the Bots that accept messages
#[test]
fn the_declaration_is_the_same_whatever_the_roster_and_list_returns_the_bots_that_accept_messages() {
    let unexpected_post = Arc::new(|_input: BotMessagePost| -> BotMessagePostResult {
        panic!("Listing must not send");
    });
    let rosters = vec![peers(&[], &[]), peers(&["A", "B"], &[]), peers(&["A", "B", "C", "D"], &["C"])];
    let mut declared: Vec<String> = Vec::new();
    for roster in &rosters {
        let roster = roster.clone();
        let candidate = message_bot_candidate(
            "A",
            &MessageBotToolDeps::new(unexpected_post.clone(), Arc::new(move || Ok(roster.clone()))),
        );
        declared.push(aiden_json::to_string(&candidate.tool.declaration()));
    }
    let unique: std::collections::HashSet<&String> = declared.iter().collect();
    assert_eq!(unique.len(), 1, "one declaration for every roster");
    assert!(!declared[0].contains("Bot B"), "no peer is named in the declaration");

    let roster = rosters[2].clone();
    let candidate = message_bot_candidate(
        "A",
        &MessageBotToolDeps::new(unexpected_post.clone(), Arc::new(move || Ok(roster.clone()))),
    );
    let listed =
        (candidate.bind)(plain_call(vec![None])).execute(&aiden_json::json!({"action": "list"})).expect("list");
    assert!(!listed.is_error);
    let bots = listed.details.get("bots").and_then(Value::as_array).expect("bots");
    let ids: Vec<&str> = bots.iter().filter_map(|bot| bot.get("id").and_then(Value::as_str)).collect();
    assert_eq!(ids, vec!["B", "D"]);

    let alone_roster = peers(&["A"], &[]);
    let alone = message_bot_candidate(
        "A",
        &MessageBotToolDeps::new(unexpected_post.clone(), Arc::new(move || Ok(alone_roster.clone()))),
    );
    let none = (alone.bind)(plain_call(vec![None])).execute(&aiden_json::json!({"action": "list"})).expect("list");
    assert_eq!(none.details.get("bots").and_then(Value::as_array).map(Vec::len), Some(0));
    assert!(none.text().unwrap_or_default().contains("No other Bot accepts messages"));
}

/// ts: a send without a target or a message is refused before posting
#[test]
fn a_send_without_a_target_or_a_message_is_refused_before_posting() {
    let candidate = message_bot_candidate(
        "A",
        &MessageBotToolDeps::new(
            Arc::new(|_input| -> BotMessagePostResult { panic!("Unexpected send") }),
            Arc::new(|| Ok(peers(&["A", "B"], &[]))),
        ),
    );
    let error =
        (candidate.bind)(plain_call(vec![None])).execute(&aiden_json::json!({"message": "hi"})).expect_err("refused");
    assert!(error.contains("needs both \"bot\" and \"message\""), "{error}");
}

/// ts: building the declaration reads no availability and posting stays authoritative
#[test]
fn building_the_declaration_reads_no_availability_and_posting_stays_authoritative() {
    let candidate = message_bot_candidate(
        "A",
        &MessageBotToolDeps::new(
            Arc::new(|_input| BotMessagePostResult::Refused {
                code: BotMessageRefusal::BotPaused,
                message: "Paused now".to_owned(),
                retry_after: None,
                bots: None,
            }),
            Arc::new(|| -> Result<Vec<BotRosterEntry>, String> {
                panic!("Declaration must not discover availability")
            }),
        ),
    );
    let result = (candidate.bind)(plain_call(vec![None]))
        .execute(&aiden_json::json!({"bot": "B", "message": "Review"}))
        .expect("execute");
    assert!(result.is_error);
    assert_eq!(details_code(&result).as_deref(), Some("bot_paused"));
}

#[derive(Clone)]
struct OfferBot {
    messages_other_bots: Option<bool>,
    accepts_bot_messages: Option<bool>,
}

/// ts: a Bot declares message_bot from the messaging switch and its own send setting, whatever the other Bots
#[test]
fn a_bot_declares_message_bot_from_the_messaging_switch_and_its_own_send_setting() {
    let messaging = Arc::new(AtomicBool::new(true));
    let bots: Arc<Mutex<HashMap<String, OfferBot>>> = Arc::new(Mutex::new(HashMap::from([
        ("A".to_owned(), OfferBot { messages_other_bots: None, accepts_bot_messages: None }),
        ("B".to_owned(), OfferBot { messages_other_bots: None, accepts_bot_messages: None }),
    ])));
    let roster_reads = Arc::new(AtomicUsize::new(0));
    let offer_for = |bot_id: &str| -> Option<String> {
        let bots_for_roster = Arc::clone(&bots);
        let reads = Arc::clone(&roster_reads);
        let tool_deps = MessageBotToolDeps::new(
            Arc::new(|_input| -> BotMessagePostResult { panic!("Declaring must not send") }),
            Arc::new(move || {
                reads.fetch_add(1, Ordering::SeqCst);
                let bots = bots_for_roster.lock().unwrap();
                Ok(bots
                    .iter()
                    .map(|(id, bot)| BotRosterEntry {
                        id: id.clone(),
                        name: id.clone(),
                        purpose: String::new(),
                        accepts_messages: bot.accepts_bot_messages != Some(false),
                        sends_messages: bot.messages_other_bots != Some(false),
                        unavailable: None,
                    })
                    .collect())
            }),
        );
        let messaging_flag = Arc::clone(&messaging);
        let bots_for_lookup = Arc::clone(&bots);
        let deps = MessageBotOfferDeps {
            tool: tool_deps,
            messaging_enabled: Arc::new(move || Ok(messaging_flag.load(Ordering::SeqCst))),
            bot: Arc::new(move |id| {
                Ok(bots_for_lookup
                    .lock()
                    .unwrap()
                    .get(id)
                    .map(|bot| MessageBotOfferBot { messages_other_bots: bot.messages_other_bots }))
            }),
        };
        message_bot_offer(bot_id, &deps)
            .expect("offer")
            .map(|candidate| aiden_json::to_string(&candidate.tool.declaration()))
    };

    let declared = offer_for("A");
    assert!(declared.is_some(), "a Bot that may send declares the tool");
    bots.lock().unwrap().insert("C".to_owned(), OfferBot { messages_other_bots: None, accepts_bot_messages: None });
    assert_eq!(offer_for("A"), declared, "another Bot being added");
    bots.lock().unwrap().get_mut("B").unwrap().accepts_bot_messages = Some(false);
    bots.lock().unwrap().get_mut("C").unwrap().accepts_bot_messages = Some(false);
    assert_eq!(offer_for("A"), declared, "no other Bot accepting messages");
    bots.lock().unwrap().remove("B");
    bots.lock().unwrap().remove("C");
    assert_eq!(offer_for("A"), declared, "no other Bot at all");
    assert_eq!(roster_reads.load(Ordering::SeqCst), 0, "the declaration never reads the other Bots");

    bots.lock().unwrap().get_mut("A").unwrap().messages_other_bots = Some(false);
    assert_eq!(offer_for("A"), None, "a Bot whose own setting stops it sending");
    bots.lock().unwrap().get_mut("A").unwrap().messages_other_bots = None;
    messaging.store(false, Ordering::SeqCst);
    assert_eq!(offer_for("A"), None, "Bot messaging switched off");
    messaging.store(true, Ordering::SeqCst);
    assert_eq!(offer_for("missing"), None, "a Bot that no longer exists");
}

/// Rust-only: `message_bot` is declared to the model byte for byte as the TypeScript declares it
#[test]
fn message_bot_is_declared_as_electron_declares_it() {
    use aiden_bots::messages::tool::{MESSAGE_BOT_DESCRIPTION, message_bot_parameters};
    let golden: serde_json::Value = serde_json::from_str(include_str!("../fixtures/bot-memory-tools.json")).unwrap();
    assert_eq!(MESSAGE_BOT_DESCRIPTION, golden["messageBot"]["description"].as_str().unwrap());
    assert_eq!(aiden_json::to_string(&message_bot_parameters()), golden["messageBot"]["parameters"].to_string());
}
