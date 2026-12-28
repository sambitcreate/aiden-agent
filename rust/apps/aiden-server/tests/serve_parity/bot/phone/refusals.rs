//! What a paired phone is told when its message is refused before the Bot does anything
//! (`runtimeError` and `refusedBeforeRunning` in main/services/aiden-remote-bot-session.ts:2408-2437 and
//! 4005-4030): why, as a conflict, and the same request may be sent again.

use std::fs;

use serde_json::{Value, json};

use crate::serve_parity::bot::phones::Phone;
use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::bot::setup::{Ticked, tick};
use crate::serve_parity::support::temp_dir;

const KEY: &str = "phone-refused-001";

async fn send(phone: &Phone, host: &Host) -> (u16, Value) {
    phone.post(&host.path("messages"), KEY, json!({ "text": "Hello?" })).await
}

/// A model that is not there now is a conflict with the reason. The phone's request is not used up: sent
/// again with the same key once the Bot has a model, it is answered (bot-session-service.ts:1406-1414).
#[tokio::test(flavor = "multi_thread")]
async fn a_message_refused_for_its_model_may_be_sent_again() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let models = host.dir.join("models.json");
    let kept = fs::read(&models).unwrap();
    fs::write(&models, r#"{ "providers": {} }"#).unwrap();
    for _ in 0..2 {
        let (status, refused) = send(&phone, &host).await;
        assert_eq!((status, &refused["error"]["code"]), (409, &json!("operation_stale")), "{refused}");
        let why = "Some selected Bot access changed or is unavailable. Review it before this Bot acts.";
        assert_eq!(refused["error"]["message"], why);
    }
    assert_eq!(host.asked(), 0);

    // A provider that went away and came back is another one, so the person chooses the model again
    // (`present`, bot-capability-store-core.ts:1598-1645).
    fs::write(&models, kept).unwrap();
    tick(&host.bots, &host.bot_id, &Ticked::default()).await;
    host.script([Reply::Say("Hi.")]);
    let (status, receipt) = send(&phone, &host).await;
    assert_eq!((status, &receipt["deduped"]), (200, &json!(false)), "{receipt}");
    let _ = phone.session_when(&host, |session| session["entries"].to_string().contains("Hi.")).await;
    phone.remote.stop().await;
    host.close().await;
}

/// A paused Bot, and one that is stopping, say so in the words the phone apps show. `aiden bots` keeps its
/// own (`defaultMessage` in bot-session-service.ts).
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_or_stopping_bot_says_so() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let pause = async |action: &str| {
        let _ = host.bots.command(&[action.to_owned(), host.bot_id.clone()]).await.unwrap();
    };
    pause("pause").await;
    let (status, refused) = send(&phone, &host).await;
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["error"]["message"], "This Bot is paused. Resume it to continue.");
    let told = host.say("Hello?").await.unwrap().unwrap_err();
    assert!(told.starts_with("paused_by_person: "), "{told}");
    pause("unpause").await;

    host.bots.stop().await;
    let (status, refused) = send(&phone, &host).await;
    assert_eq!((status, &refused["error"]["code"]), (409, &json!("operation_stale")), "{refused}");
    assert_eq!(refused["error"]["message"], "Aiden is stopping.");
    phone.remote.stop().await;
    host.close().await;
}

/// A Bot that is being deleted is not found, though its deletion has not finished.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_being_deleted_is_not_found() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    // The list of Bots takes no change, so the deletion stays unfinished.
    let list = host.dir.join("bot-service").join("bots.json");
    let kept = fs::read(&list).unwrap();
    fs::remove_file(&list).unwrap();
    fs::create_dir(&list).unwrap();
    let _ = host.bots.delete_bot(&host.bot_id).await.unwrap_err();
    fs::remove_dir(&list).unwrap();
    fs::write(&list, kept).unwrap();
    let (status, refused) = send(&phone, &host).await;
    assert_eq!((status, &refused["error"]["code"]), (404, &json!("not_found")), "{refused}");
    phone.remote.stop().await;
    host.close().await;
}
