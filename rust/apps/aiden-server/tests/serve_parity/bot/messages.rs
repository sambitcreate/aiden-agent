//! What one Bot of `aiden serve` writes to another (`packages/cli/src/bot-durable.ts:198-246`,
//! `main/services/bot-messages/`).

use std::time::Duration;

use aiden_server::serve_parity::state::atomic_json;
use serde_json::{Value, json};

use crate::serve_parity::bot::routine_turns::{Host, Reply, messages};
use crate::serve_parity::support::temp_dir;

/// `list` names the Bots that take messages (tool.ts), and the answer of the one written to starts a turn
/// of its sender. Before, serve had no `list`, and the tool waited for the other Bot's whole turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_finds_another_and_goes_on_with_its_answer() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let eve = host.add_bot("Eve").await;
    let send = json!({ "bot": eve, "message": "When do we meet?" });
    // The sender's last words and Eve's answer may come in either order.
    host.script([
        Reply::Call("message_bot", json!({ "action": "list" })),
        Reply::Call("message_bot", send),
        Reply::Say("On Friday."),
        Reply::Say("On Friday."),
        Reply::Say("Eve says Friday."),
    ]);
    let _ = host.say("Ask Eve when we meet.").await.unwrap().unwrap();
    host.answer_reached(&host.bot_id).await;
    let listed: Value = serde_json::from_str(&host.asked.lock().unwrap()[1]).unwrap();
    let listed = listed["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(listed.contains(&eve) && listed.contains("Eve") && !listed.contains(&host.bot_id), "{listed}");
    let last = host.last_asked();
    assert!(last.contains("<bot_reply") && last.contains("On Friday."), "{last}");
    let session = host.status().await;
    assert_eq!(session["entries"].as_array().unwrap().last().unwrap()["content"], "Eve says Friday.");
    host.close().await;
}

/// A message is saved before it is sent, so its sender hears the answer after a restart too
/// (bot-durable.ts:719-727 starts the courier once the conversations are open)
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_reaches_its_sender_after_a_restart() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let eve = host.add_bot("Eve").await;
    host.script([Reply::Hold]);
    host.posted_by(&eve, "When do we meet?");
    host.wait_asked(1).await;
    host.bots.stop().await;
    assert_eq!(messages(&host.dir)[0]["status"], "delivered", "it still waits for the answer");

    let serve = host.serve().await;
    host.script([Reply::Say("On Friday."), Reply::Say("Thanks.")]);
    let resumed = serve.bots.resume_durable(&host.bot_id, Some("resume-1")).await.unwrap();
    assert_eq!(resumed["reply"], "On Friday.");
    let heard = async {
        while !host.last_asked().contains("<bot_reply") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), heard).await.expect("Eve hears the answer");
    assert!(host.last_asked().contains("On Friday."), "{}", host.last_asked());
    serve.stop().await;
    host.close().await;
}

/// rust-only: the list earlier versions of this server kept in the ledger's place doesn't turn the
/// messages off, and goes when a Bot is deleted
#[tokio::test(flavor = "multi_thread")]
async fn an_old_list_of_messages_is_set_aside() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let eve = host.add_bot("Eve").await;
    let bots = host.dir.join("bots");
    let old = json!({ "version": 1, "messages": [{ "fromBotId": eve, "toBotId": host.bot_id, "text": "Hi" }] });
    atomic_json(&bots.join("bot-messages.json"), &old).unwrap();
    host.script([Reply::Say("On Friday.")]);
    let _ = host.message_from(&eve, "When do we meet?").await;
    assert_eq!(messages(&host.dir).len(), 1);
    assert!(bots.join("bot-messages.json.serve-old").exists());
    host.bots.delete_bot(&eve).await.unwrap();
    assert!(messages(&host.dir).is_empty() && !bots.join("bot-messages.json.serve-old").exists());
    host.close().await;
}
