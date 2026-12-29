//! What a Bot works with in a chat from before its durable session, as a paired phone uses it (`tools` in
//! `packages/cli/src/bots.ts:452-617`, given to the turn at `daemon-chats.ts:808`).

use std::time::Duration;

use aiden_bots::pause_store::BotPauseOrigin;
use base64::Engine as _;
use serde_json::{Value, json};

use crate::serve_parity::bot::phones::Phone;
use crate::serve_parity::bot::routine_turns::{Host, Reply};
use crate::serve_parity::bot::setup::{
    Ticked, create_bot_chat, custom_access, managed_home, save_access, tick, with_file,
};
use crate::serve_parity::support::{make_solid_png_1x1, temp_dir};

fn offered(request: &str) -> Vec<String> {
    let request: Value = serde_json::from_str(request).unwrap();
    let tools = request["tools"].as_array().cloned().unwrap_or_default();
    tools.iter().filter_map(|tool| tool["function"]["name"].as_str()).map(str::to_owned).collect()
}

fn touch_ran() -> Reply {
    Reply::Call("run_command", json!({ "command": "touch ran", "description": "Makes a file" }))
}

/// Sends `turn` from the phone, and waits until the Bot answered.
async fn send(host: &Host, phone: &Phone, chat_id: &str, turn: Value) {
    let before = host.asked();
    let key = format!("turn-{}", uuid::Uuid::new_v4());
    let path = format!("/chats/{chat_id}/turns");
    let (status, answer) = phone.ask("POST", &path, Some(turn), &[("idempotency-key", &key)]).await;
    assert_eq!(status, 202, "{answer}");
    host.wait_asked(before + 1).await;
    host.daemon.wait_for_chat_idle(chat_id).await;
}

/// The Bot gets the tools the person gave it and no other, also where the model asks for one by name.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_works_in_an_old_chat_with_what_the_person_gave_it() {
    let tmp = temp_dir();
    let host = Host::open_with_chats(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let (calendar, calls) = host.connect_calendar(&["add_event"]).await;
    let ticked = Ticked { connections: &["Calendar"], others: &["Subagents"], ..Ticked::default() };
    tick(&host.bots, &host.bot_id, &ticked).await;
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
    let helper = json!({ "tasks": [{ "role": "scout", "label": "Look", "task": "Look around." }] });
    host.script([
        Reply::Call("write_file", json!({ "path": "note.txt", "content": "Lunch at noon" })),
        Reply::Call("srv-cal__add_event", json!({ "title": "Lunch" })),
        touch_ran(),
        Reply::Call("subagent", helper),
        Reply::Say("The helper looked."),
        Reply::Say("Done."),
    ]);
    send(&host, &phone, &chat_id, json!({ "text": "Plan lunch." })).await;

    let asked = host.asked.lock().unwrap().clone();
    let tools = offered(&asked[0]);
    for given in ["read_file", "write_file", "srv-cal__add_event", "subagent"] {
        assert!(tools.contains(&given.to_owned()), "{given}: {tools:?}");
    }
    for withheld in ["run_command", "web_search", "inspect_image", "bot_memory"] {
        assert!(!tools.contains(&withheld.to_owned()), "{withheld}: {tools:?}");
    }
    let home = managed_home(&host.dir, &host.bot_id);
    assert_eq!(std::fs::read_to_string(home.join("note.txt")).unwrap(), "Lunch at noon");
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert!(!home.join("ran").exists());
    let last = asked.last().unwrap();
    for told in ["executed", "This tool is outside the Bot capability grant.", "The helper looked."] {
        assert!(last.contains(told), "{told}: {last}");
    }
    assert_eq!(asked.len(), 6, "five steps of the Bot and one of its helper");
    phone.remote.stop().await;
    calendar.close();
    host.close().await;
}

/// A chat the person gave less than its Bot offers only that much, though the Bot has more.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_with_less_access_gets_only_its_own_tools() {
    let tmp = temp_dir();
    let host = Host::open_with_chats(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let (calendar, calls) = host.connect_calendar(&["add_event"]).await;
    let wide = Ticked { shell: true, connections: &["Calendar"], ..Ticked::default() };
    tick(&host.bots, &host.bot_id, &wide).await;
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
    let before = host.bots.capability_store.get_chat_policy(&chat_id).unwrap();
    let less = custom_access(&host.bots, &Ticked::default()).await;
    let file = json!({
        "botId": host.bot_id, "chatId": chat_id, "expectedRevision": before.revision,
        "access": {
            "mode": "custom", "catalogRevision": less["catalogRevision"], "custom": less["custom"],
            "expectedBotPolicyRevision": before.bot_policy_revision,
        },
    });
    let _ = with_file(&host.bots, &["chat-access"], &file).await.unwrap();
    let call = Reply::Call("srv-cal__add_event", json!({ "title": "Lunch" }));
    host.script([touch_ran(), call, Reply::Say("I can't.")]);
    send(&host, &phone, &chat_id, json!({ "text": "Plan lunch." })).await;
    let tools = offered(&host.asked.lock().unwrap()[0]);
    assert!(tools.contains(&"read_file".to_owned()), "{tools:?}");
    assert!(!tools.iter().any(|tool| tool == "run_command" || tool.contains("cal")), "{tools:?}");
    assert_eq!((host.asked(), calls.lock().unwrap().len()), (3, 0));
    assert!(!managed_home(&host.dir, &host.bot_id).join("ran").exists());
    phone.remote.stop().await;
    calendar.close();
    host.close().await;
}

/// A turn ends when the person changes what the Bot may do, also while the model works on its answer
/// (`daemon-chats.ts:555-558`): nothing more goes to a provider or a connection they may have taken away.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_ends_when_the_bots_access_changes() {
    let tmp = temp_dir();
    let host = Host::open_with_chats(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let (calendar, calls) = host.connect_calendar(&["add_event"]).await;
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
    host.script([Reply::Hold]);
    let turn = send(&host, &phone, &chat_id, json!({ "text": "Plan lunch." }));
    let change = async {
        host.wait_asked(1).await;
        tick(&host.bots, &host.bot_id, &Ticked { shell: true, ..Ticked::default() }).await;
    };
    let ended = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(turn, change) }).await;
    assert!(ended.is_ok(), "the turn waits for the model");
    assert_eq!((host.asked(), calls.lock().unwrap().len()), (1, 0));

    // The next turn starts from what the person allows now.
    host.script([touch_ran(), Reply::Say("Done.")]);
    let before = host.asked();
    send(&host, &phone, &chat_id, json!({ "text": "Try again." })).await;
    let tools = offered(&host.asked.lock().unwrap()[before]);
    assert!(tools.contains(&"run_command".to_owned()) && !tools.iter().any(|tool| tool.contains("cal")), "{tools:?}");
    assert!(managed_home(&host.dir, &host.bot_id).join("ran").exists());
    phone.remote.stop().await;
    calendar.close();
    host.close().await;
}

/// Pause, Stop and access taken away end a command that is running already, and nothing follows it
/// (`pauseBot`, `bots.ts:267-283`; `daemon-chats.ts:556-558`).
#[tokio::test(flavor = "multi_thread")]
async fn what_ends_a_turn_ends_the_command_it_runs() {
    for how in ["pause", "stop", "access"] {
        let tmp = temp_dir();
        let host = Host::open_with_chats(tmp.path()).await;
        let phone = Phone::pair(&host).await;
        tick(&host.bots, &host.bot_id, &Ticked { shell: true, ..Ticked::default() }).await;
        let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
        let command = json!({ "command": "echo $$ > pid; sleep 30; touch ran", "description": "Waits" });
        host.script([Reply::Call("run_command", command), Reply::Say("Done.")]);
        let home = managed_home(&host.dir, &host.bot_id);
        let ending = async {
            let running = async {
                while !std::fs::read_to_string(home.join("pid")).is_ok_and(|pid| pid.ends_with('\n')) {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(10), running).await.expect("the command runs");
            match how {
                "pause" => drop(host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli).await.unwrap()),
                "stop" => host.daemon.cancel_chat(&chat_id, "user_stop").await,
                _ => tick(&host.bots, &host.bot_id, &Ticked::default()).await,
            }
        };
        let turn = send(&host, &phone, &chat_id, json!({ "text": "Wait." }));
        let ended = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(turn, ending) }).await;
        assert!(ended.is_ok(), "{how}: the turn waits for the command");
        let pid = std::fs::read_to_string(home.join("pid")).unwrap();
        let gone = async {
            while std::process::Command::new("ps").args(["-p", pid.trim()]).output().unwrap().status.success() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), gone).await.unwrap_or_else(|_| panic!("{how}: it still runs"));
        assert!(!home.join("ran").exists(), "{how}");
        assert_eq!(host.asked(), 1, "{how}: the model is not asked again");
        phone.remote.stop().await;
        host.close().await;
    }
}

/// A model without eyes asks about a picture of the chat by the name its message gives it
/// (`daemon-chats.ts:1350-1357`, `main/services/vision-analysis-tool-core.ts`).
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_of_an_old_chat_is_looked_at_with_the_model_for_pictures() {
    let tmp = temp_dir();
    let host = Host::open_with_chats(tmp.path()).await;
    host.add_picture_model();
    let phone = Phone::pair(&host).await;
    let access = custom_access(&host.bots, &Ticked { model: "Eyes", ..Ticked::default() }).await;
    let eyes = json!({ "providerId": access["custom"]["providerId"], "modelId": access["custom"]["modelId"] });
    let mut access = custom_access(&host.bots, &Ticked::default()).await;
    access["visionModel"] = eyes;
    let _ = save_access(&host.bots, &host.bot_id, access).await.unwrap();
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;

    let picture = base64::engine::general_purpose::STANDARD.encode(make_solid_png_1x1(255, 0, 0, 255));
    let upload = json!({ "name": "shed.png", "mimeType": "image/png", "kind": "image", "data": picture });
    let (status, uploaded) = phone.ask("POST", &format!("/chats/{chat_id}/attachments"), Some(upload), &[]).await;
    assert_eq!(status, 201, "{uploaded}");
    let id = uploaded["id"].as_str().unwrap().to_owned();
    host.script([Reply::Say("Which part?")]);
    send(&host, &phone, &chat_id, json!({ "text": "What is this?", "attachmentIds": [id] })).await;
    let first = host.asked.lock().unwrap()[0].clone();
    let name = first.split("Attached image: ").nth(1).and_then(|rest| rest.split(' ').next()).expect("its name");
    assert!(offered(&first).contains(&"inspect_image".to_owned()));

    let look = json!({ "imageRef": name, "question": "Which colour?" });
    host.script([Reply::Call("inspect_image", look), Reply::Say("All red."), Reply::Say("It is red.")]);
    send(&host, &phone, &chat_id, json!({ "text": "The colour." })).await;
    let asked = host.asked.lock().unwrap().clone();
    let shown: Vec<Value> =
        asked.iter().filter(|body| body.contains(&picture)).map(|body| serde_json::from_str(body).unwrap()).collect();
    assert_eq!(shown.len(), 1, "{asked:?}");
    assert_eq!(shown[0]["model"], "eyes");
    assert!(asked.last().unwrap().contains("All red."));
    phone.remote.stop().await;
    host.close().await;
}

/// Pi shortens a Bot's old chat like any other (`daemon-chats.ts:1170-1212`): when it has grown too long,
/// and when the model refuses a request as too long. Nothing of it goes to the workspace's memory.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_old_chat_is_shortened_and_goes_on() {
    let tmp = temp_dir();
    let host = Host::open_with_chats(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let chat_id = create_bot_chat(&host.bots, &host.bot_id, "test").await;
    let part = |name: &str| json!({ "text": format!("{name} {}", "word ".repeat(6_000)) });
    host.script([
        Reply::Say("One."),
        Reply::Say("Two."),
        Reply::SayAfter("Three.", 24_500),
        Reply::Say("They told a story."),
    ]);
    for name in ["ALPHA", "BETA", "GAMMA"] {
        send(&host, &phone, &chat_id, part(name)).await;
    }
    let asked = host.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 4, "three answers and one summary");
    assert!(asked[3].contains("ALPHA") && offered(&asked[3]).is_empty(), "{}", asked[3]);
    assert_eq!(host.daemon.compaction_summaries(&chat_id).len(), 1);

    host.script([Reply::Say("Four.")]);
    send(&host, &phone, &chat_id, part("DELTA")).await;
    let next = host.asked.lock().unwrap().last().unwrap().clone();
    assert!(next.contains("They told a story.") && next.contains("GAMMA") && !next.contains("ALPHA"), "{next}");

    let refused = "This model's maximum context length is 8000 tokens. However, your messages resulted in 9000 tokens.";
    host.script([Reply::Refuse(400, refused), Reply::Say("They went on."), Reply::Say("Five.")]);
    send(&host, &phone, &chat_id, json!({ "text": "And then?" })).await;
    let next = host.asked.lock().unwrap().last().unwrap().clone();
    assert_eq!(host.asked(), 8, "the refused request, a summary and the answer");
    assert!(
        next.contains("They went on.") && next.contains("And then?") && !next.contains("They told a story."),
        "{next}"
    );
    phone.remote.stop().await;
    host.close().await;
}
