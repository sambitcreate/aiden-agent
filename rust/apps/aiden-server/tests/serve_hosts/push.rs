//! rust-only: the `aiden serve` wiring of phone alerts (`/device/push*`, contract revision 76), which
//! main keeps in `packages/cli/src/remote.ts` without a test.

use std::path::Path;
use std::sync::Arc;

use aiden_bots::application_service::BotApplicationService;
use aiden_bots::bot_store::{BotStore, BotStoreOptions};
use aiden_bots::delivery::in_quiet_hours;
use aiden_bots::types::{BotInterruptions, BotQuietHours, BotUpdateInput};
use aiden_core::{Clock as _, EnvSnapshot, SystemClock};
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_json::{Value, json};
use aiden_remote_host::state::DeviceType;
use aiden_remote_proto::Capability;
use aiden_schedule::types::{
    BotRoutineSchedule, ScheduledRunResult, ScheduledTaskInput, ScheduledTaskMode, ScheduledTaskPermission,
};

use crate::client::Client;
use crate::push_relay::{Relay, registration};
use crate::support::{
    HOST_ANALYTICS_LOCK, ServeFixture, WORKSPACE_ID, fake_provider, issue_input, start_host, start_host_alerting,
    wait_until,
};

const API: &str = "/api/aiden/v1";

async fn register(client: &Client, credential: &str, token: &str) -> (u16, Value) {
    let accepts = json!({ "accepts": ["push:alerts", "runs:observe"] });
    client.post(&format!("{API}/device/capabilities"), credential, "accept-alerts-00001", &accepts).await;
    let authorization = format!("Bearer {credential}");
    let headers = [
        ("authorization", authorization.as_str()),
        ("aiden-protocol-version", "1"),
        ("content-type", "application/json"),
        ("idempotency-key", "register-alerts-0001"),
    ];
    let body = aiden_json::to_string(&registration(token));
    let answer = client.send("PUT", &format!("{API}/device/push"), &headers, Some(body.as_bytes())).await;
    (answer.status, answer.json())
}

/// A new chat's first turn, run to its end.
async fn finish_a_run(client: &Client, credential: &str, key: &str) {
    let chat = json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID });
    let created = client.post(&format!("{API}/chats"), credential, &format!("chat-{key}"), &chat).await;
    assert_eq!(created.status, 201);
    let chat = format!("{API}/chats/{}", created.json().get("id").and_then(Value::as_str).unwrap());
    let hello = json!({ "text": "Hello there" });
    assert_eq!(client.post(&format!("{chat}/turns"), credential, &format!("turn-{key}"), &hello).await.status, 202);
    let messages = async || {
        let read = client.get(&chat, credential, &[]).await.json();
        read.get("messages").and_then(Value::as_array).map_or(0, Vec::len)
    };
    wait_until("the reply", messages, |count| *count == 2).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_phone_hears_a_finished_run_until_it_is_revoked() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let relay = Arc::new(Relay::default());
    let (host, client) = start_host_alerting(&fixture, false, EnvSnapshot::default(), Some(relay.clone())).await;
    let client = client.unwrap();
    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    let desktop = host.registry().issue_device(issue_input("Mac", DeviceType::Mac, "test")).await.unwrap();
    let (token, other_token) = ("a".repeat(64), "b".repeat(64));
    assert_eq!(register(&client, &desktop.credential, &token).await.0, 403, "alerts are for phones");
    let (status, body) = register(&client, &phone.credential, &token).await;
    assert_eq!((status, body.get("enabled")), (200, Some(&Value::Bool(true))), "{body:?}");

    finish_a_run(&client, &desktop.credential, "heard-000000001").await;
    assert_eq!(relay.next(1).await.len(), 1, "one alert, and none for starting or registering");

    // The other phone's alert shows that this run was told before the server stops.
    let other = host.registry().issue_device(issue_input("Other phone", DeviceType::Iphone, "test")).await.unwrap();
    assert_eq!(register(&client, &other.credential, &other_token).await.0, 200);
    assert!(host.revoke_device(&phone.device.id).await.unwrap());
    finish_a_run(&client, &desktop.credential, "heard-by-other-1").await;
    assert_eq!(relay.next(1).await.len(), 1, "a revoked phone hears nothing");

    // The stop cuts a reply short, and that is no news for a phone.
    let cut_short = provider.enqueue_streamed_reply("Write a long story").unwrap();
    cut_short.push("Once upon a time");
    let chat = json!({ "workspaceId": WORKSPACE_ID, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID });
    let chat = client.post(&format!("{API}/chats"), &desktop.credential, "chat-cut-short-01", &chat).await.json();
    let turns = format!("{API}/chats/{}/turns", chat.get("id").and_then(Value::as_str).unwrap());
    let story = json!({ "text": "Write a long story" });
    assert_eq!(client.post(&turns, &desktop.credential, "turn-cut-short-01", &story).await.status, 202);
    let asked = async || provider.requests().iter().any(|request| format!("{request:?}").contains("long story"));
    wait_until("the reply begins", asked, |asked| *asked).await;
    host.stop().await;
    assert!(relay.next(0).await.is_empty(), "stopping sends nothing");
    assert_eq!(*relay.tokens.lock().unwrap(), [token, other_token]);
}

/// The built-in relay has no address, so a server that is only started offers no alerts.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_without_a_relay_refuses_a_registration() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let fixture = ServeFixture::new(None);
    let env = EnvSnapshot::from_pairs([("AIDEN_PUSH_RELAY_TOKEN", "unused")]);
    let (host, client) = start_host(&fixture, false, env).await;
    let phone = host.registry().issue_device(issue_input("Phone", DeviceType::Iphone, "test")).await.unwrap();
    assert_ne!(register(&client.unwrap(), &phone.credential, &"a".repeat(64)).await.0, 200);
    host.stop().await;
}

fn set_interruptions(bots: &BotApplicationService, fixture: &ServeFixture, id: &str, to: BotInterruptions) {
    let dir = fixture.agent_dir.join("bot-service");
    let bot = BotStore::new(BotStoreOptions::new(move || dir.clone())).get(id).unwrap().unwrap();
    bots.update_bot(&BotUpdateInput {
        id: bot.id,
        expected_revision: bot.revision,
        name: bot.name,
        description: bot.description,
        instructions: bot.instructions,
        avatar: bot.avatar,
        chat_activity: None,
        interruptions: Some(to),
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    })
    .unwrap();
}

/// Moves every message that still waits to a moment ago.
fn make_deliveries_due(agent_dir: &Path) {
    let mut moved = 0;
    for bot in std::fs::read_dir(agent_dir.join("bots")).unwrap() {
        let file = bot.unwrap().path().join("deliveries.json");
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        let mut saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        let now = SystemClock::new().now_ms();
        for row in saved.as_array_mut().unwrap() {
            if row.get("sentAt").is_none() {
                row["createdAt"] = serde_json::json!(now - 2_000);
                row["deliverAfter"] = serde_json::json!(now - 1_000);
                moved += 1;
            }
        }
        std::fs::write(&file, saved.to_string()).unwrap();
    }
    assert_eq!(moved, 1, "one message waits");
}

/// The deliveries of `packages/cli/src/bots.ts:618-690`: a finished routine alerts now, or once the
/// Bot's quiet hours are over, also after a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_bots_routine_alerts_a_phone_and_waits_for_the_bots_quiet_hours() {
    let _analytics_guard = HOST_ANALYTICS_LOCK.lock().await;
    let provider = fake_provider();
    let fixture = ServeFixture::new(Some(&provider.base_url()));
    let relay = Arc::new(Relay::default());
    let (host, client) = start_host_alerting(&fixture, false, EnvSnapshot::default(), Some(relay.clone())).await;
    let mut phone = issue_input("Phone", DeviceType::Iphone, "test");
    phone.capabilities = Some(vec![Capability::ServerRead, Capability::ChatRead, Capability::BotRead]);
    phone.accepts_bot_capabilities = true;
    let phone = host.registry().issue_device(phone).await.unwrap();
    assert_eq!(register(&client.unwrap(), &phone.credential, &"a".repeat(64)).await.0, 200);

    host.bots.acknowledge_notice(true).unwrap();
    let bot = serde_json::json!({
        "name": "Scout", "instructions": "", "providerId": LM_STUDIO_PROVIDER_ID, "model": E2E_MODEL_ID,
    });
    let bot = host.bots.create_bot(&bot).await.unwrap()["id"].as_str().unwrap().to_owned();
    host.bots.command(&["enable-durable".to_owned()]).await.unwrap();
    let quiet = |start: &str, end: &str| {
        let quiet_hours = BotQuietHours { enabled: true, start: start.to_owned(), end: end.to_owned() };
        BotInterruptions { quiet_hours, daily_limit: 5 }
    };
    let zone = aiden_schedule::tz::system_timezone();
    let now = || SystemClock::new().now_ms();
    let halves = [quiet("00:00", "12:00"), quiet("12:00", "00:00")];
    let held = halves.into_iter().find(|half| in_quiet_hours(half, now(), &zone)).unwrap();
    let never = BotInterruptions { quiet_hours: BotQuietHours { enabled: false, ..held.quiet_hours.clone() }, ..held };
    set_interruptions(&host.bot_application, &fixture, &bot, never.clone());
    let run_routine = async |prompt: &str, answer: &str| {
        let reply = provider.enqueue_streamed_reply(prompt).unwrap();
        reply.push(answer);
        reply.finish(false);
        let routine = ScheduledTaskInput {
            name: "Brief".to_owned(),
            mode: Some(ScheduledTaskMode::Llm),
            prompt: Some(prompt.to_owned()),
            cron: "0 9 * * *".to_owned(),
            timezone: Some("UTC".to_owned()),
            permission: Some(ScheduledTaskPermission::ReadOnly),
            enabled: Some(true),
            bot_id: Some(bot.clone()),
            routine_schedule: Some(BotRoutineSchedule::Daily { time: "09:00".to_owned() }),
            ..ScheduledTaskInput::default()
        };
        let routine = host.scheduler.save(routine, false).await.unwrap().id;
        let run = host.scheduler.run_now(&routine, Some(prompt)).await.unwrap();
        assert_eq!(run.result, ScheduledRunResult::Success, "{run:?}");
    };
    run_routine("Write the morning brief", "First brief.").await;
    assert_eq!(relay.next(1).await, [("Scout".to_owned(), "First brief.".to_owned())]);

    set_interruptions(&host.bot_application, &fixture, &bot, held);
    run_routine("Write the evening brief", "Held brief.").await;
    set_interruptions(&host.bot_application, &fixture, &bot, never);
    host.stop().await;
    assert!(relay.next(0).await.is_empty(), "the Bot keeps quiet");

    // The message was due in quiet hours that are over by the time the server is back.
    make_deliveries_due(&fixture.agent_dir);
    let (host, _) = start_host_alerting(&fixture, false, EnvSnapshot::default(), Some(relay.clone())).await;
    assert_eq!(relay.next(1).await, [("Scout".to_owned(), "Held brief.".to_owned())]);

    let kept = || {
        let bots = std::fs::read_dir(fixture.agent_dir.join("bots")).unwrap();
        bots.filter(|bot| bot.as_ref().unwrap().path().join("deliveries.json").exists()).count()
    };
    assert_eq!(kept(), 1);
    host.bots.delete_bot(&bot).await.unwrap();
    assert_eq!(kept(), 0, "nothing the Bot said is kept");
    host.stop().await;
}
