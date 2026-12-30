//! A Bot's conversation on a paired phone (`createCliRemoteBots`, packages/cli/src/remote-bots.ts:139-279,
//! over `AidenRemoteBotSessionService`). Every answer is read as strictly as the iPhone and Android apps do.

use std::sync::Arc;
use std::time::Duration;

use aiden_bots::pause_store::BotPauseOrigin;
use aiden_remote_host::state::{DeviceType, IssueDeviceInput};
use aiden_remote_proto::Capability;
use aiden_remote_proto::bot::session::{
    parse_bot_memory, parse_bot_message_receipt, parse_bot_routine_notification_list,
    parse_bot_routine_suggestion_list, parse_bot_session, parse_bot_session_entries_page, parse_bot_session_event,
    parse_bot_session_state_view,
};
use aiden_remote_proto::bot::{parse_bot_preset_list, parse_bot_routine_list};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::serve_parity::bot::phones::Phone;
use crate::serve_parity::bot::planning::{daily, say};
use crate::serve_parity::bot::routine_turns::{Host, Reply, TASK, remember};
use crate::serve_parity::bot::setup::with_file;
use crate::serve_parity::support::{HttpsSseStream, temp_dir};

type Parsed = Result<aiden_json::Value, aiden_remote_proto::ProtoError>;

/// Reads `answer` as the apps do.
#[track_caller]
pub fn read(parse: impl Fn(&aiden_json::Value) -> Parsed, answer: &Value) {
    let shown = aiden_json::parse(&answer.to_string()).unwrap();
    if let Err(error) = parse(&shown) {
        panic!("no app can read this: {}: {answer:#}", error.message());
    }
}

/// One event of a Bot's stream: its id, and what it says.
pub struct Event {
    pub id: String,
    pub body: Value,
}

impl Event {
    pub fn kind(&self) -> &str {
        self.body["type"].as_str().unwrap()
    }

    /// The Bot's finished answer, when this is one.
    fn answer(&self) -> Option<&str> {
        let entry = &self.body["payload"]["entry"];
        entry["text"].as_str().filter(|_| entry["role"] == "assistant")
    }
}

pub async fn next(events: &mut HttpsSseStream) -> Event {
    loop {
        let block = events.next_event(Duration::from_secs(20)).await.expect("another event");
        let field = |name: &str| block.lines().find_map(|line| line.strip_prefix(name)).map(str::trim);
        let Some(data) = field("data:") else { continue };
        let body: Value = serde_json::from_str(data).unwrap();
        read(parse_bot_session_event, &body);
        let id = field("id:").expect("every event can be resumed from").to_owned();
        assert_eq!(id, format!("{}:{}", body["epoch"].as_str().unwrap(), body["seq"]));
        assert_eq!(field("event:"), body["type"].as_str());
        return Event { id, body };
    }
}

/// Reads on until `done`, and returns what came with it last.
pub async fn read_until(events: &mut HttpsSseStream, done: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        seen.push(next(events).await);
        if done(seen.last().unwrap()) {
            return seen;
        }
    }
}

impl Host {
    pub fn path(&self, rest: &str) -> String {
        format!("/bots/{}/{rest}", self.bot_id)
    }
}

impl Phone {
    pub async fn session(&self, host: &Host) -> Value {
        let session = self.get(&host.path("session")).await;
        read(parse_bot_session, &session);
        session
    }

    /// Reads the session until `ready`.
    pub async fn session_when(&self, host: &Host, ready: impl Fn(&Value) -> bool) -> Value {
        let read = async {
            loop {
                let session = self.session(host).await;
                if ready(&session) {
                    return session;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), read).await.expect("the session gets there")
    }
}

fn texts(entries: &Value) -> Vec<&str> {
    entries.as_array().unwrap().iter().filter_map(|entry| entry["text"].as_str()).collect()
}

/// `session`, `openEvents` and `olderEntries` (aiden-remote-bot-session.ts:3300-3420): the apps can read the
/// conversation, and a stream that broke goes on where it stopped. Before, serve sent its own file, which
/// neither app could decode, and every reconnect began again.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_reads_a_conversation_and_goes_on_with_its_stream() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    host.script([Reply::Say("One."), Reply::Say("Two."), Reply::Say("Three.")]);
    let _ = host.say("First").await.unwrap().unwrap();
    let phone = Phone::pair(&host).await;

    let session = phone.session(&host).await;
    assert_eq!(session["botId"], host.bot_id);
    assert_eq!(texts(&session["entries"]), ["First", "One."]);
    assert_eq!((&session["state"], &session["interrupted"]), (&json!("idle"), &json!(false)));
    assert_eq!((&session["question"], &session["approval"]), (&Value::Null, &Value::Null));
    assert_eq!(session["hasOlder"], false);

    let mut events = phone.events(&host.path("session/events"), None).await;
    let first = next(&mut events).await;
    assert_eq!(first.kind(), "snapshot");
    assert_eq!(texts(&first.body["payload"]["session"]["entries"]), ["First", "One."]);
    let (status, receipt) = phone.post(&host.path("messages"), "phone-second-0001", json!({ "text": "Second" })).await;
    assert_eq!(status, 200, "{receipt}");
    read(parse_bot_message_receipt, &receipt);
    let seen = read_until(&mut events, |event| event.answer() == Some("Two.")).await;
    assert!(seen.iter().all(|event| event.kind() != "snapshot"), "nothing it had is sent again");
    let last = seen.last().unwrap().id.clone();
    drop(events);

    let _ = host.say("Third").await.unwrap().unwrap();
    let mut events = phone.events(&host.path("session/events"), Some(&last)).await;
    let missed = read_until(&mut events, |event| event.answer() == Some("Three.")).await;
    assert!(missed.iter().all(|event| event.kind() != "snapshot"), "only what it missed");
    assert!(missed.iter().all(|event| event.answer() != Some("Two.")), "and not what it had");
    // A cursor of another session starts from the whole conversation.
    let mut other = phone.events(&host.path("session/events"), Some("another-session:4")).await;
    assert_eq!(next(&mut other).await.kind(), "snapshot");

    let session = phone.session(&host).await;
    let entries = session["entries"].as_array().unwrap();
    let before = entries.last().unwrap()["id"].as_str().unwrap();
    let older = phone.get(&host.path(&format!("session/entries?before={before}&limit=2"))).await;
    read(parse_bot_session_entries_page, &older);
    assert_eq!(texts(&older["entries"]), ["Two.", "Third"]);
    assert_eq!((&older["epoch"], &older["hasOlder"]), (&session["epoch"], &json!(true)));
    phone.remote.stop().await;
    host.close().await;
}

/// `approval` in the session and `respondApproval` (aiden-remote-bot-session.ts:4380-4470); `needsYou`
/// follows the live projection (remote-bots.ts:58-137). The Bot goes on with the phone's answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_is_asked_and_answers() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let (_calendar, calls) = host.connect_calendar(&["create_event"]).await;
    let phone = Phone::pair(&host).await;
    assert!(phone.bots().await.iter().all(|(_, row)| row["needsYou"].is_null()), "it did not ask for that");
    let granted = phone.accept(&["bot:needs-you", "bot:last-active"]).await;
    assert!(granted.contains(&"bot:needs-you".to_owned()), "{granted:?}");
    let mut events = phone.events(&host.path("session/events"), None).await;
    let rows = async || phone.bots().await.into_iter().next().unwrap().1;
    let row = rows().await;
    assert_eq!((&row["needsYou"], &row["lastActiveAt"]), (&Value::Null, &Value::Null), "{row}");

    for (decision, made) in [("deny", 0), ("allow", 1)] {
        host.script([Reply::Call("srv-cal__create_event", json!({})), say()]);
        let key = format!("phone-book-{decision}-0001");
        let (status, receipt) = phone.post(&host.path("messages"), &key, json!({ "text": "Book it." })).await;
        assert_eq!(status, 200, "{receipt}");
        let asked =
            read_until(&mut events, |event| event.kind() == "approval" && !event.body["payload"]["approval"].is_null())
                .await;
        let approval = asked.last().unwrap().body["payload"]["approval"].clone();
        let session = phone.session(&host).await;
        assert_eq!((&session["approval"], &session["state"]), (&approval, &json!("running")));
        assert_eq!(rows().await["needsYou"], true);

        let path = format!("/approvals/{}/respond", approval["waitId"].as_str().unwrap());
        let (status, answer) =
            phone.post(&path, &format!("answer-{decision}-0001"), json!({ "decision": decision })).await;
        assert_eq!((status, &answer["decision"]), (200, &json!(decision)), "{answer}");
        let _ = read_until(&mut events, |event| event.answer() == Some("Done.")).await;
        assert_eq!(calls.lock().unwrap().len(), made);
        let session = phone.session_when(&host, |session| session["state"] == "idle").await;
        assert_eq!(session["approval"], Value::Null);
        let (status, late) = phone.post(&path, "answer-late-000001", json!({ "decision": "allow" })).await;
        assert_eq!(status, 409, "{late}");
    }
    let row = rows().await;
    assert!(row["needsYou"].is_null() && row["lastActiveAt"].is_string() && row["lastTurnEnd"].is_null(), "{row}");
    phone.remote.stop().await;
    host.close().await;
}

/// `send`, `stop`, `resume` and `dismiss` answer with a receipt at once and never wait for the Bot, and the
/// same key is carried out once (aiden-remote-bot-session.ts:3960-4180).
#[tokio::test(flavor = "multi_thread")]
async fn a_phones_requests_are_answered_at_once_and_carried_out_once() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let answer = Arc::new(Notify::new());
    host.script([Reply::After(Arc::clone(&answer), Box::new(Reply::Say("One.")))]);
    let send = async || phone.post(&host.path("messages"), "phone-first-00001", json!({ "text": "First" })).await;
    let (status, receipt) = send().await;
    assert_eq!((status, &receipt["deduped"], &receipt["state"]), (200, &json!(false), &json!("running")), "{receipt}");
    let (_, again) = send().await;
    assert_eq!(again["submissionId"], receipt["submissionId"]);
    host.wait_asked(1).await;
    answer.notify_one();
    let session = phone.session_when(&host, |session| session["state"] == "idle").await;
    assert_eq!(texts(&session["entries"]), ["First", "One."]);
    assert_eq!(host.asked(), 1);

    let act = async |action: &str, key: &str| {
        let (status, view) = phone.post(&host.path(action), key, json!({})).await;
        assert_eq!(status / 100, 2, "{action}: {view}");
        read(parse_bot_session_state_view, &view);
        view
    };
    for (action, key) in [("resume", "phone-resume-0001"), ("dismiss", "phone-dismiss-001")] {
        host.script([Reply::Hold]);
        let asked = host.asked();
        let held = host.say(if action == "resume" { "Resume me" } else { "Drop me" });
        host.wait_asked(asked + 1).await;
        host.cut_off().await;
        assert_eq!(held.await.unwrap().unwrap()["status"], "interrupted");
        let session = phone.session(&host).await;
        assert_eq!((&session["state"], &session["interrupted"]), (&json!("interrupted"), &json!(true)));
        host.script([Reply::Say("Resumed.")]);
        let view = act(action, key).await;
        assert_eq!(view["state"], if action == "resume" { "running" } else { "idle" }, "{action}: {view}");
        let session = phone.session_when(&host, |session| session["state"] == "idle").await;
        assert!(texts(&session["entries"]).contains(&"Resumed."), "{session}");
        let _ = act(action, key).await;
        assert_eq!(phone.session(&host).await["state"], "idle", "{action} is not done again");
        if action == "dismiss" {
            // The reply nobody asked for is still scripted.
            let _ = host.say("Take it").await.unwrap().unwrap();
        }
    }

    host.script([Reply::Hold]);
    let asked = host.asked();
    let held = host.say("Stop me");
    host.wait_asked(asked + 1).await;
    let _ = act("stop", "phone-stop-00001").await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "dismissed");
    assert_eq!(phone.session(&host).await["interrupted"], false);

    let _ = host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli).await.unwrap();
    let (status, refused) = phone.post(&host.path("messages"), "phone-paused-0001", json!({ "text": "Hello?" })).await;
    assert_eq!(status, 409, "{refused}");
    phone.remote.stop().await;
    host.close().await;
}

/// Switches the Bot's quiet hours off, so that what it tells is shown at any time of day. A new Bot is
/// quiet from 22:00 to 07:00 by this computer's clock.
async fn never_quiet(host: &Host) {
    let bot = host.bots.command(&["get".into(), host.bot_id.clone()]).await.unwrap();
    let update = json!({
        "id": bot["id"], "expectedRevision": bot["revision"], "name": bot["name"],
        "instructions": bot["instructions"], "avatar": bot["avatar"],
        "interruptions": { "quietHours": { "enabled": false, "start": "22:00", "end": "07:00" }, "dailyLimit": 5 },
    });
    let _ = with_file(&host.bots, &["update"], &update).await.unwrap();
}

/// `presets`, `memory`, `routines`, `proposals` and `routineNotifications` (remote-bots.ts:252-271): what the
/// computer offers a phone, and what a phone can change
#[tokio::test(flavor = "multi_thread")]
async fn a_phone_has_the_bots_templates_memory_and_routines() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    never_quiet(&host).await;
    let scheduler = host.scheduler();
    let phone = Phone::pair(&host).await;
    let _ = phone.accept(&["bot:cards"]).await;
    let server = phone.get("/server").await;
    let features: Vec<&str> = server["features"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    for feature in ["bot-durable-session-v1", "bot-presets-v1", "bot-memory-v1", "bot-routines-v1", "bot-proactive-v1"]
    {
        assert!(features.contains(&feature), "{feature}: {features:?}");
    }
    // Main's CLI has neither (docs/cli-durable-bots.md), so a phone doesn't show them.
    for feature in ["bot-activity-v1", "bot-attachments-v1", "bot-connection-requests-v1"] {
        assert!(!features.contains(&feature), "{feature}: {features:?}");
    }
    let withdraw = host.path(&format!("queued/{}/withdraw", uuid::Uuid::new_v4()));
    assert_eq!(phone.post(&withdraw, "phone-withdraw-01", json!({})).await.0, 403, "no phone is given that");

    let presets = phone.get("/bot-presets").await;
    read(parse_bot_preset_list, &presets);
    let preset = json!({ "presetId": presets["presets"][0]["id"] });
    host.script([Reply::Say("Hello, I am new.")]);
    let (status, made) = phone.post("/bots/from-preset", "phone-preset-0001", preset.clone()).await;
    assert_eq!((status, &made["created"]), (201, &json!(true)), "{made}");
    assert_eq!(made["bot"]["name"], presets["presets"][0]["name"]);
    let (status, again) = phone.post("/bots/from-preset", "phone-preset-0002", preset).await;
    assert_eq!((status, &again["created"]), (200, &json!(false)), "{again}");
    assert_eq!(again["bot"]["id"], made["bot"]["id"]);
    let made = format!("/bots/{}/session", made["bot"]["id"].as_str().unwrap());
    let introduced = async {
        while !texts(&phone.get(&made).await["entries"]).contains(&"Hello, I am new.") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), introduced).await.expect("the new Bot introduces itself");

    let _ = host.ask("I like tea.", vec![remember("memory", "Likes tea."), say()]).await;
    let memory = phone.get(&host.path("memory")).await;
    read(parse_bot_memory, &memory);
    assert!(memory.to_string().contains("Likes tea."), "{memory}");
    let (status, cleared) =
        phone.post(&host.path("memory/edits"), "phone-memory-0001", json!({ "edit": { "kind": "clear" } })).await;
    assert_eq!((status, &cleared["ok"]), (200, &json!(true)), "{cleared}");
    assert!(!phone.get(&host.path("memory")).await.to_string().contains("tea"));

    let routines = phone.get(&host.path("routines")).await;
    read(parse_bot_routine_list, &routines);
    assert_eq!(routines["routines"][0]["id"], TASK);
    let routine = json!({ "name": "News", "message": "Bring the news.", "schedule": { "kind": "daily", "time": "08:00" }, "timezone": "UTC" });
    let (status, made) = phone.post(&host.path("routines"), "phone-routine-001", routine).await;
    assert_eq!(status, 201, "{made}");
    let path = host.path(&format!("routines/{}", made["id"].as_str().unwrap()));
    let revision = made["revision"].as_str().unwrap().to_owned();
    let (status, paused) =
        phone.ask("PATCH", &path, Some(json!({ "enabled": false })), &[("if-match", &revision)]).await;
    assert_eq!((status, &paused["enabled"]), (200, &json!(false)), "{paused}");
    let revision = paused["revision"].as_str().unwrap().to_owned();
    let (status, gone) = phone.ask("DELETE", &path, None, &[("if-match", &revision)]).await;
    assert_eq!(status, 204, "{gone}");
    assert!(!host.tasks().iter().any(|task| task.name == "News"));

    let suggestions = phone.get(&host.path("routine-suggestions")).await;
    read(parse_bot_routine_suggestion_list, &suggestions);
    let mut card = daily("Evening brief");
    card["action"] = json!("propose");
    let _ = host.ask("What could you do each evening?", vec![Reply::Call("routines", card), say()]).await;
    let session = phone.session(&host).await;
    let entries = session["entries"].as_array().unwrap();
    let card = entries.iter().find(|entry| entry["type"] == "routine_proposal").expect("the card is shown");
    let path = host.path(&format!("routine-proposals/{}/respond", card["proposalId"].as_str().unwrap()));
    let (status, answer) = phone.post(&path, "phone-accept-0001", json!({ "decision": "accept" })).await;
    assert_eq!((status, &answer["status"]), (200, &json!("accepted")), "{answer}");
    assert!(host.tasks().iter().any(|task| task.name == "Evening brief" && task.enabled));
    let other = host.path(&format!("routine-proposals/{}/respond", uuid::Uuid::new_v4()));
    let (status, _) = phone.post(&other, "phone-accept-0002", json!({ "decision": "accept" })).await;
    assert_eq!(status, 404);

    host.script([Reply::Say("The digest.")]);
    let _ = scheduler.run_now(TASK, None).await.unwrap();
    let feed = phone.get("/bots/routine-notifications").await;
    read(parse_bot_routine_notification_list, &feed);
    assert!(feed.to_string().contains("The digest."), "{feed}");
    phone.remote.stop().await;
    host.close().await;
}

/// A phone that watches sees a turn begin, the text while the Bot writes it, and how the turn ended
/// (`partial`, `state` and `entry` events, aiden-remote-bot-session.ts:2900-3100). Before, the text came
/// only with the finished answer
#[tokio::test(flavor = "multi_thread")]
async fn a_watching_phone_sees_each_turn_begin_be_written_and_end() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let mut events = phone.events(&host.path("session/events"), None).await;
    assert_eq!(next(&mut events).await.body["payload"]["session"]["state"], "idle");
    let state = |event: &Event, state: &str| event.kind() == "state" && event.body["payload"]["state"] == state;

    // Nothing is left to answer with, so the provider fails.
    assert!(host.say("Hello").await.unwrap().is_err());
    let seen = read_until(&mut events, |event| state(event, "idle")).await;
    assert!(seen.iter().any(|event| state(event, "running")));
    let failed = |event: &&Event| event.body["payload"]["entry"]["type"] == "failed_turn";
    assert_eq!(seen.iter().find(failed).unwrap().body["payload"]["entry"]["retryText"], "Hello");

    let rest = Arc::new(Notify::new());
    host.script([Reply::Parts("Hi, ", Arc::clone(&rest), "friend.")]);
    let sent = host.say("Are you there?");
    let written = |event: &Event| event.kind() == "partial" && event.body["payload"]["text"] == "Hi, ";
    let _ = read_until(&mut events, written).await;
    assert_eq!(phone.session(&host).await["partial"], "Hi, ", "also for a phone that opens the chat now");
    rest.notify_one();
    let _ = read_until(&mut events, |event| event.answer() == Some("Hi, friend.")).await;
    assert_eq!(sent.await.unwrap().unwrap()["reply"], "Hi, friend.");
    phone.remote.stop().await;
    host.close().await;
}

/// v0.75.0 (#1198): a fast model writes a word every few milliseconds. The phone gets the text in steps of
/// 40 ms, every step the whole text so far, no number left out, and the answer behind its last words.
#[tokio::test(flavor = "multi_thread")]
async fn a_fast_reply_reaches_a_phone_in_steps_without_a_gap() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let mut events = phone.events(&host.path("session/events"), None).await;
    let first = next(&mut events).await;

    let words: Vec<String> = (0..200).map(|index| format!("w{index} ")).collect();
    let whole = words.concat();
    host.script([Reply::Words(words)]);
    let began = std::time::Instant::now();
    let sent = host.say("Tell me a lot.");
    let ended = |event: &Event| event.kind() == "state" && event.body["payload"]["state"] == "idle";
    let seen = read_until(&mut events, ended).await;
    let took = began.elapsed().as_millis();
    assert_eq!(sent.await.unwrap().unwrap()["reply"], whole);

    let seqs: Vec<u64> = [&first].into_iter().chain(&seen).map(|event| event.body["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs, (seqs[0]..=seqs[0] + seen.len() as u64).collect::<Vec<_>>());
    // The finished answer takes the text's place, and then the text is cleared.
    let written = |event: &Event| event.body["payload"]["text"].as_str().filter(|text| !text.is_empty()).map(str::len);
    let steps: Vec<usize> = seen.iter().filter_map(written).collect();
    assert!(steps.len() > 2, "the text is seen while it is written: {steps:?}");
    assert!((steps.len() as u128) <= took / 40 + 2, "{} steps in {took} ms", steps.len());
    assert!(steps.is_sorted() && steps.iter().all(|step| *step <= whole.len()), "{steps:?}");
    let last_step = seen.iter().rposition(|event| written(event).is_some());
    assert!(last_step < seen.iter().position(|event| event.answer() == Some(&whole)), "nothing after the answer");
    phone.remote.stop().await;
    host.close().await;
}

/// The Bots in the sidebar of a paired computer: their last reply, Needs you, a failed turn and a pause
/// (`listBots` and `botSignals`, packages/cli/src/remote.ts:535-541, and parity.test.mjs:7976-8110).
/// Before, the feed named no Bot
#[tokio::test(flavor = "multi_thread")]
async fn a_paired_computer_sees_the_bots_of_the_server() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let (_calendar, _) = host.connect_calendar(&["create_event"]).await;
    host.script([Reply::Say("Ready.")]);
    let _ = host.say("Hello").await.unwrap().unwrap();
    let phone = Phone::pair(&host).await;
    let computer = IssueDeviceInput {
        name: "Mac".to_owned(),
        device_type: Some(DeviceType::Mac),
        client_version: "test".to_owned(),
        capabilities: Some(vec![Capability::BotRead, Capability::ChatRead, Capability::HostEvents]),
        accepts_bot_capabilities: true,
        accepts_progress_capabilities: true,
        authorize_commit: None,
    };
    let issued = phone.remote.state.issue_device(computer).await.unwrap();
    let mac = Phone::on(Arc::clone(&phone.remote), issued.credential).await;
    let mut feed = mac.events("/host/events", None).await;
    let mut row = async |ready: &dyn Fn(&Value) -> bool| loop {
        let block = feed.next_event(Duration::from_secs(20)).await.expect("the Bot's row");
        let Some(data) = block.lines().find_map(|line| line.strip_prefix("data:")) else { continue };
        let event: Value = serde_json::from_str(data).unwrap();
        let listed = event["payload"]["bots"].as_array().cloned().unwrap_or_default();
        let shown = listed.into_iter().chain([event["payload"].clone()]);
        if let Some(row) = shown.into_iter().find(|row| row["id"] == *host.bot_id && ready(row)) {
            return row;
        }
    };
    let first = row(&|_| true).await;
    assert_eq!((&first["preview"], &first["summarized"]), (&json!("Ready."), &json!(true)), "{first}");
    assert!(first["lastReplyAt"].is_string() && first["needsYou"].is_null() && first["failed"].is_null(), "{first}");

    host.script([Reply::Call("srv-cal__create_event", json!({})), Reply::Say("Booked.")]);
    let sent = host.say("Book it.");
    let _ = row(&|row| row["needsYou"] == true).await;
    let _ = host.allow_next().await;
    let _ = sent.await.unwrap().unwrap();
    let _ = row(&|row| row["preview"] == "Booked." && row["needsYou"].is_null()).await;
    // A routine's report counts as a reply, at once and without a turn in the chat (v0.75.0, #1204).
    let scheduler = host.scheduler();
    host.script_routine([Reply::Say("All sorted.")]);
    assert_eq!(scheduler.run_now(TASK, None).await.unwrap().output, "All sorted.");
    let _ = row(&|row| {
        row["preview"].as_str().is_some_and(|preview| preview.ends_with(": All sorted."))
            && row["lastReplyAt"].is_string()
            && row["lastReplyAt"] != first["lastReplyAt"]
    })
    .await;
    let session = mac.get(&format!("/bots/{}/session", host.bot_id)).await;
    let report = session["entries"].as_array().unwrap().iter().find(|entry| entry["label"].is_string());
    let report = report.unwrap_or_else(|| panic!("{session}"));
    let text = format!("{}: All sorted.", report["label"].as_str().unwrap());
    assert_eq!(
        (&report["type"], &report["role"], &report["text"]),
        (&json!("message"), &json!("assistant"), &json!(text))
    );
    host.script([Reply::Hold]);
    let held = host.say("Work.");
    let _ = row(&|row| row["sessionState"] == "running" && row["preview"] == "Work.").await;
    host.cut_off().await;
    assert_eq!(held.await.unwrap().unwrap()["status"], "interrupted");
    // A turn that waits for Resume is what the sidebar calls failed (host-feed-bot-signals.test.ts).
    let _ = row(&|row| row["failed"] == true).await;
    let _ = host.bots.pause_bot(&host.bot_id, BotPauseOrigin::Cli).await.unwrap();
    let _ = row(&|row| row["paused"] == true || row["sessionState"] == "unavailable").await;
    phone.remote.stop().await;
    host.close().await;
}

/// `revokeDevice` (packages/cli/src/remote.ts:804-830) ends that phone's streams only
#[tokio::test(flavor = "multi_thread")]
async fn a_revoked_phone_hears_nothing_more() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let phone = Phone::pair(&host).await;
    let access = vec![Capability::BotRead, Capability::ChatRead];
    let (device, credential) = phone.remote.issue_device("Old phone", Some(access), true, false).await.unwrap();
    let old = Phone::on(Arc::clone(&phone.remote), credential).await;
    let (mut kept, mut ended) =
        (phone.events(&host.path("session/events"), None).await, old.events(&host.path("session/events"), None).await);
    assert_eq!((next(&mut kept).await.kind(), next(&mut ended).await.kind()), ("snapshot", "snapshot"));
    assert!(phone.remote.revoke_device(&device).await.unwrap());
    host.script([Reply::Say("Only for you.")]);
    let _ = host.say("Hello").await.unwrap().unwrap();
    let _ = read_until(&mut kept, |event| event.answer() == Some("Only for you.")).await;
    while let Some(event) = ended.next_event(Duration::from_secs(5)).await {
        assert!(!event.contains("Only for you."), "{event}");
    }
    phone.remote.stop().await;
    host.close().await;
}
