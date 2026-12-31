//! Two Aidens on one profile: the one that has the Bots answers the messages between them.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use aiden_bot_runtime::profile_lock::{ProfileLockResult, acquire_bot_profile_lock};
use aiden_bots::messages::courier::{BotMessagePost, BotMessagePostResult};
use aiden_server::serve_parity::state::atomic_json;
use serde_json::{Value, json};

use crate::serve_parity::bot::phones::Phone;
use crate::serve_parity::bot::routine_turns::{Host, Reply, messages};
use crate::serve_parity::bot::setup::bot_folder;
use crate::serve_parity::support::temp_dir;

/// Leaves the one saved message as it is before its Bot was asked.
fn unsend(host: &Host) {
    let file = host.dir.join("bots").join("bot-messages.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let row = saved["rows"][0].as_object_mut().unwrap();
    row.remove("submissionId");
    for effect in row["effects"].as_array_mut().unwrap() {
        let effect = effect.as_object_mut().unwrap();
        effect.remove("submissionId");
        effect.remove("acknowledgedAt");
    }
    atomic_json(&file, &saved).unwrap();
    fs::remove_dir_all(bot_folder(&host.dir, &host.bot_id)).unwrap();
}

/// rust-only: a server started while another Aiden has the Bots changes none of their messages and takes
/// none, and answers them once the other one is gone (bot-durable.ts:725-734 starts the messages only after
/// `initialize`). It used to end every open message as failed
#[tokio::test(flavor = "multi_thread")]
async fn the_messages_wait_while_another_aiden_has_the_bots() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let eve = host.add_bot("Eve").await;
    host.script([Reply::Hold]);
    host.posted_by(&eve, "When do we meet?");
    host.wait_asked(1).await;
    host.bots.stop().await;
    unsend(&host);
    let file = host.dir.join("bots").join("bot-messages.json");
    let saved = fs::read(&file).unwrap();

    let ProfileLockResult::Ok(other) = acquire_bot_profile_lock(&host.dir.join("bots")).unwrap() else {
        panic!("nobody has the Bots")
    };
    let serve = host.serve().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fs::read(&file).unwrap(), saved, "{:#?}", messages(&host.dir));
    let id = uuid::Uuid::new_v4().to_string();
    let posted = serve.bots.post_bot_message(BotMessagePost::new(eve.as_str(), &host.bot_id, "Hello?", id));
    assert!(matches!(posted, BotMessagePostResult::Refused { .. }), "{posted:?}");
    assert_eq!(messages(&host.dir).len(), 1);
    assert_eq!(host.asked(), 1);

    host.script([Reply::Say("On Friday."), Reply::Say("Thanks.")]);
    other.release().unwrap();
    let answered = async {
        while host.asked() < 3 || messages(&host.dir)[0]["status"] != json!("answered") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(20), answered).await;
    assert!(done.is_ok(), "{:#?}", messages(&host.dir));
    assert!(host.last_asked().contains("On Friday."), "{}", host.last_asked());
    serve.stop().await;
    host.close().await;
}

/// rust-only: a phone that asks something of a Bot while another Aiden has the Bots is told what to do, and
/// the same request goes through once that one is gone. It used to read as an error of the server
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_told_to_quit_the_other_aiden() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let _ = host.ask("Good morning", vec![Reply::Say("Morning.")]).await;
    host.bots.stop().await;
    let ProfileLockResult::Ok(other) = acquire_bot_profile_lock(&host.dir.join("bots")).unwrap() else {
        panic!("nobody has the Bots")
    };
    host.bots = crate::serve_parity::bots_and_subagents::open_live_bots(&host.dir, Arc::clone(&host.daemon)).await;
    let phone = Phone::pair(&host).await;
    let send = async || phone.post(&host.path("messages"), "phone-held-000001", json!({ "text": "Hello?" })).await;
    let ask = async |action: &str| phone.post(&host.path(action), &format!("phone-{action}-00001"), json!({})).await;
    for (status, refused) in [send().await, ask("resume").await, ask("stop").await, ask("dismiss").await] {
        assert_eq!((status, &refused["error"]["code"]), (409, &json!("operation_stale")), "{refused}");
        let told = "Another Aiden on this computer has the Bots of this profile open. Quit it, then try again.";
        assert_eq!(refused["error"]["message"], told);
    }

    other.release().unwrap();
    host.script([Reply::Say("Hi.")]);
    let (status, sent) = send().await;
    assert_eq!(status, 200, "{sent}");
    let _ = phone.session_when(&host, |session| session["entries"].to_string().contains("Hi.")).await;
    phone.remote.stop().await;
    host.close().await;
}
