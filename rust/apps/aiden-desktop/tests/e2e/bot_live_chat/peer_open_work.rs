//! Open work a Bot files while it handles another Bot's request (`bot-peers/host-main.ts:235-262`).

use aiden_bots::open_work::types::BotOpenWorkSource;
use aiden_e2e::{Options, ToolScenario};
use aiden_json::json;

use super::outside_content::{approve_peer, ask, call, create_bot, launch, open};

const REQUEST: &str = "Please book the van for Friday.";
const ANSWER: &str = "The van is booked for Friday.";

/// rust-only: a Bot handling a peer's request can file work under that exchange. Its answer goes back to
/// the Bot that asked (`observeBotPeerReply`), which can't make a new task out of it
#[test]
fn a_peers_request_becomes_open_work_and_its_answer_does_not() {
    let mut app = launch(Options::default().empty());
    create_bot(&app, "bot-sender");
    create_bot(&app, "bot-receiver");
    let pair = approve_peer(&app, "bot-sender", "bot-receiver");
    let add = |title: &str| call("open_work", json!({ "action": "add", "title": title }));
    let scripted = |prompt: &str, title: &str, reply: &str| ToolScenario {
        prompt: prompt.to_owned(),
        calls: vec![add(title)],
        final_text: reply.to_owned(),
    };
    let on_request = app.provider.enqueue_tool_scenario(scripted(REQUEST, "Book the van", ANSWER)).expect("script");
    let on_answer = app.provider.enqueue_tool_scenario(scripted(ANSWER, "Drive the van", "Noted.")).expect("script");

    open(&mut app, "bot-sender");
    let send = json!({ "action": "send", "peerId": pair, "kind": "request", "title": "The van", "text": REQUEST });
    let answers = ask(&mut app, "Ask the other Bot to book it.", vec![call("message_peer", send)]);
    assert!(answers[0].1.contains("accepted"), "{answers:?}");
    app.wait_until("the peer files the work", |_| on_request.state().completed);
    app.wait_until("the answer comes back", |_| on_answer.state().completed);

    let filed = on_request.state().results;
    assert!(aiden_json::to_string(&filed[0].1).contains("Book the van"), "{filed:?}");
    let refused = on_answer.state().results;
    assert!(aiden_json::to_string(&refused[0].1).contains("cannot create a new task"), "{refused:?}");

    let work = |bot: &str| app.state().services.bots.runtime.open_work.tool_snapshot(bot).expect("open work").items;
    let received = work("bot-receiver");
    let item = received.iter().find(|item| item.title == "Book the van").expect("the new item");
    let BotOpenWorkSource::Peer { role, peer_bot_id, submission_id, entry_id, .. } = &item.source else {
        panic!("filed under the exchange: {item:?}");
    };
    assert_eq!((role.as_str(), peer_bot_id.as_str()), ("incoming", "bot-sender"));
    assert!(submission_id.is_some() && entry_id.is_some(), "{item:?}");
    assert!(!work("bot-sender").iter().any(|item| item.title == "Drive the van"));
}
